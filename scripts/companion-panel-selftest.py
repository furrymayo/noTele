#!/usr/bin/env python3
"""scripts/companion-panel-selftest.py: checks scripts/companion-panel.py and
the panel it writes (docs/control/notele-basketball.companionconfig).

1. The committed export is what the generator writes now (regenerate with
   `python3 scripts/companion-panel.py` after any change).
2. Key 8 reads TAKE's refusals in control's own order: the Refusal variants
   in `take()` (crates/api/src/state.rs) map one to one, in order, onto the
   key-8 expression, with NO CONTROL first and RT BACK / ON AIR / ready
   after every refusal (D-079; design d075-rt-alarm §2.1).
3. Every state a key's expression can produce has a style row, and every
   style row is reachable (keys 7, 8, 13, 24).
4. No secret: the token variable is empty, never persisted into the export
   with a value, and every Authorization header is the expression on it.
5. The keys sit where docs/control/COMPANION.md and the M5-10 layout put
   them: TAKE 8, OUT 16, CLEAN 32 on both pages; RT 7, GPU 13, SEEN 24,
   NORMAL 31 on page 2.
6. Behaviour: the COMMITTED export's expressions are evaluated (a small
   evaluator for the Companion expression subset the export uses; any other
   form, operator, function, variable or a /health field a case lacks is a
   FAIL, never a skip) against hand-written /health cases, each with the
   key-8/7/13/24 states and TAKE outcome expected for it. The expectations
   are written here from take() and COMPANION.md §3, never from
   companion-panel.py, so a wrong predicate in the generator cannot make
   itself pass: one case per refusal proving the field it binds to, first-
   match precedence of simultaneous causes (RT + GPU included), mixed core /
   render RT (B1, B2), NO CONTROL, and an exhaustive sweep of the TAKE
   fields. The panel never shows ready / RT BACK / ON AIR when TAKE is
   refused; where TAKE accepts because every graphic is already taken but
   the panel cannot see that and shows the refusal, the case says so
   (ALREADY_TAKEN, approved basketball design D-079).

Exit 0 = all pass; 1 = a failure (each printed).
"""
import importlib.util
import itertools
import json
import math
import pathlib
import re
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
GEN = ROOT / "scripts" / "companion-panel.py"
EXPORT = ROOT / "docs" / "control" / "notele-basketball.companionconfig"
STATE = ROOT / "crates" / "api" / "src" / "state.rs"

fails = []


def check(ok, what):
    print(("ok   " if ok else "FAIL ") + what)
    if not ok:
        fails.append(what)


spec = importlib.util.spec_from_file_location("companion_panel", GEN)
assert spec is not None and spec.loader is not None
panel = importlib.util.module_from_spec(spec)
spec.loader.exec_module(panel)

# 1. Committed export is current.
with tempfile.TemporaryDirectory() as td:
    fresh = pathlib.Path(td) / "panel.companionconfig"
    sys.argv = ["companion-panel.py", "--out", str(fresh)]
    panel.main()
    check(EXPORT.exists() and EXPORT.read_bytes() == fresh.read_bytes(),
          f"{EXPORT.relative_to(ROOT)} matches the generator's output")
    cfg = json.loads(fresh.read_text())

exprs = {v["options"]["variableName"]: v["entity"]["options"]["expression"]["value"]
         for v in cfg["expressionVariables"].values()}


def states(name):
    """The states an expression yields, in evaluation order."""
    return re.findall(r"\? '([a-z]+)'|: '([a-z]+)'$", exprs[name])


def ordered(name):
    out = []
    for a, b in states(name):
        out.append(a or b)
    return out


# 2. Key 8 order against take().
src = STATE.read_text()
m = re.search(r"\n    pub fn take\(\n.*?\n    }\n", src, re.S)
check(m is not None, "found take() in crates/api/src/state.rs")
variants = re.findall(r"Refusal::([A-Za-z]+)", m.group(0) if m else "")
variants = [v for v in variants if v != "NoGraphic"]  # TAKE of one graphic only; key 8 takes all
dedup = []
for v in variants:
    if v not in dedup:
        dedup.append(v)
TAKE_TO_KEY = {"NoShow": ["noshow"], "CleanOn": ["clean"], "RtIncomplete": ["rtfault"],
               "RtStarting": ["rtstart"], "GpuSlow": ["gpuslow"],
               # gpu_take_block names which one (gpu.rs not_ready(): unread, else settling).
               "GpuNotReady": ["gpuunread", "gpusettle"]}
check(set(dedup) == set(TAKE_TO_KEY),
      f"take() refusals are the ones key 8 knows: {dedup}")
expected = ["noctl"] + [k for v in dedup for k in TAKE_TO_KEY.get(v, [v])] + ["rtback", "onair", "ready"]
got = ordered("nt_k8")
check(got == expected, f"key 8 order {got} == take() order {expected}")

# 3. States <-> style rows.
for var, table in (("nt_k8", panel.K8), ("nt_k7", panel.K7), ("nt_k13", panel.K13), ("nt_k24", panel.K24)):
    produced = set(ordered(var))
    check(produced == set(table), f"{var}: states {sorted(produced)} == style rows {sorted(table)}")

# B1: red FAULT only from rt_take_block, amber UNPROTECTED from rt_state with a null block.
k7 = exprs["nt_k7"]
check(re.search(r"rt_take_block'\) == 'rt_incomplete' \? 'fault'", k7) is not None,
      "key 7 FAULT comes from rt_take_block == rt_incomplete (B1)")
check(k7.index("'fault'") < k7.index("'amber'") and
      re.search(r"rt_state'\) == 'incomplete' \? 'amber'", k7) is not None,
      "key 7 UNPROTECTED comes from rt_state == incomplete after the take_block checks (B1)")

# 4. No secret.
cv = cfg["custom_variables"]
check(cv.get("nt_token", {}).get("defaultValue") == "", "nt_token is empty in the export")
text = json.dumps(cfg)
bearers = re.findall(r"Bearer ([^\"\\]*)", text)
check(bool(bearers) and all(b.startswith("${$(custom:nt_token)}") for b in bearers),
      f"every Authorization header is the nt_token expression ({len(bearers)} found)")
check(re.search(r"[A-Za-z0-9_\-]{40,}", text.replace("noteleHealthPollTrig1", "")) is None,
      "no long token-like string in the export")

# 5. Layout.
def at(page, key):
    r, c = divmod(key - 1, 8)
    return cfg["pages"][str(page)]["controls"].get(str(r), {}).get(str(c))


def label(page, key):
    b = at(page, key)
    if not b:
        return None
    for layer in b["style"]["layers"]:
        if layer.get("id") == "text0":
            return layer["text"]["value"]
    return None


for pg in (1, 2):
    for key, want in ((8, "TAKE"), (16, "OUT"), (32, "CLEAN")):
        check(want in json.dumps(label(pg, key)), f"page {pg} key {key} is {want}")
for key, want in ((7, "RT"), (13, "GPU"), (24, "SEEN"), (31, "NORMAL")):
    check(want in json.dumps(label(2, key)), f"page 2 key {key} is {want}")


# 6. Behaviour. Everything below reads the COMMITTED export and nothing from
# companion-panel.py (check 1 ties the two together).
#
# 6a. The evaluator: Companion's expression language, only the part the
# export uses, with JavaScript semantics. Anything else raises ExprError,
# which is a FAIL.
class ExprError(Exception):
    pass


TOKEN = re.compile(r"""
    (?P<ws>\s+)
  | (?P<num>\d+(?:\.\d+)?)
  | (?P<str>'(?:[^'\\]|\\.)*')
  | (?P<var>\$\((?P<ns>[a-z]+):(?P<vn>[A-Za-z0-9_]+)\))
  | (?P<tpl>`)
  | (?P<op>==|!=|<=|[!?:(),>%-])
  | (?P<name>[A-Za-z_][A-Za-z0-9_]*)
""", re.X)
LEVELS = (("==", "!="), ("<=", ">"), ("-",), ("%",))  # loosest first
FUNCS = ("jsonpath", "round")


def lex_string(s):
    out, i = [], 1
    while i < len(s) - 1:
        if s[i] == "\\":
            if s[i + 1] not in "\\'":
                raise ExprError(f"string escape \\{s[i + 1]}")
            out.append(s[i + 1])
            i += 2
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def lex_template(src, i):
    """A template literal from src[i] (the backtick): (parts, next index);
    parts are text or parsed `${...}` expressions."""
    parts, text, i = [], [], i + 1
    while True:
        if i >= len(src):
            raise ExprError("unterminated template literal")
        c = src[i]
        if c == "`":
            parts.append("".join(text))
            return parts, i + 1
        if c == "\\" or src.startswith("$(", i):
            raise ExprError(f"template text form {src[i:i + 2]!r}")
        if src.startswith("${", i):
            parts.append("".join(text))
            text = []
            j, depth = i + 2, 1
            while depth:
                if j >= len(src):
                    raise ExprError("unterminated ${ in template literal")
                if src[j] == "`":
                    raise ExprError("nested template literal")
                if src[j] == "'":
                    m = TOKEN.match(src, j)
                    if not m or not m.group("str"):
                        raise ExprError("unterminated string in template")
                    j = m.end()
                    continue
                depth += {"{": 1, "}": -1}.get(src[j], 0)
                j += 1
            parts.append(parse(src[i + 2:j - 1]))
            i = j
            continue
        text.append(c)
        i += 1


def lex(src):
    toks, i = [], 0
    while i < len(src):
        if src[i] == "`":
            parts, i = lex_template(src, i)
            toks.append(("tpl", parts))
            continue
        m = TOKEN.match(src, i)
        if not m or m.end() == i:
            raise ExprError(f"unknown form at {src[i:i + 12]!r}")
        i = m.end()
        k = m.lastgroup
        if k == "ws":
            continue
        if k in ("ns", "vn"):
            k = "var"
        if k == "num":
            toks.append(("lit", float(m.group()) if "." in m.group() else int(m.group())))
        elif k == "str":
            toks.append(("lit", lex_string(m.group())))
        elif k == "var":
            toks.append(("var", (m.group("ns"), m.group("vn"))))
        else:
            toks.append((k, m.group()))
    return toks


def parse(src):
    toks, pos = lex(src), [0]

    def peek():
        return toks[pos[0]] if pos[0] < len(toks) else (None, None)

    def expect(kind, val):
        if peek() != (kind, val):
            raise ExprError(f"expected {val!r}, got {peek()[1]!r} in {src[:60]!r}")
        pos[0] += 1

    def cond():
        c = binary(0)
        if peek() == ("op", "?"):
            pos[0] += 1
            a = cond()
            expect("op", ":")
            return ("cond", c, a, cond())
        return c

    def binary(lvl):
        if lvl == len(LEVELS):
            return unary()
        left = binary(lvl + 1)
        while peek()[0] == "op" and peek()[1] in LEVELS[lvl]:
            op = peek()[1]
            pos[0] += 1
            left = ("bin", op, left, binary(lvl + 1))
        return left

    def unary():
        if peek() == ("op", "!"):
            pos[0] += 1
            return ("not", unary())
        return primary()

    def primary():
        kind, val = peek()
        pos[0] += 1
        if kind in ("lit", "var", "tpl"):
            return (kind, val)
        if (kind, val) == ("op", "("):
            e = cond()
            expect("op", ")")
            return e
        if kind == "name" and val in FUNCS:
            expect("op", "(")
            args = [cond()]
            while peek() == ("op", ","):
                pos[0] += 1
                args.append(cond())
            expect("op", ")")
            return ("call", val, args)
        raise ExprError(f"unknown form {val!r} in {src[:60]!r}")

    tree = cond()
    if pos[0] != len(toks):
        raise ExprError(f"trailing {peek()[1]!r} in {src[:60]!r}")
    return tree


def jskind(v):
    if v is None:
        return "null"
    if isinstance(v, bool):
        return "bool"
    if isinstance(v, (int, float)):
        return "num"
    if isinstance(v, str):
        return "str"
    if isinstance(v, dict):
        return "obj"
    raise ExprError(f"value {v!r}")


def truthy(v):
    k = jskind(v)
    return {"null": False, "obj": True}.get(k, bool(v) if k != "num" else (v != 0 and v == v))


def jsstr(v):
    k = jskind(v)
    if k == "obj":
        raise ExprError("object in a template literal")
    if k in ("null", "bool"):
        return json.dumps(v)
    if k == "num" and float(v).is_integer():
        return str(int(v))
    return str(v)


def num(v, op):
    k = jskind(v)
    if k == "null" and op in ("<=", ">"):
        return 0  # JavaScript: null compares as 0
    if k != "num":
        raise ExprError(f"{op} on a {k}")
    return v


class Panel:
    """Evaluates the export's expressions for one /health case."""

    def __init__(self, trees, values):
        self.trees, self.values, self.done, self.busy = trees, values, {}, set()

    def var(self, ns, name):
        if ns == "expression":
            if name in self.done:
                return self.done[name]
            if name not in self.trees or name in self.busy:
                raise ExprError(f"$(expression:{name}) unknown or circular")
            self.busy.add(name)
            self.done[name] = self.ev(self.trees[name])
            self.busy.discard(name)
            return self.done[name]
        if f"{ns}:{name}" not in self.values:
            raise ExprError(f"$({ns}:{name}) has no value in this case")
        return self.values[f"{ns}:{name}"]

    def ev(self, t):
        kind = t[0]
        if kind == "lit":
            return t[1]
        if kind == "var":
            return self.var(*t[1])
        if kind == "tpl":
            return "".join(p if isinstance(p, str) else jsstr(self.ev(p)) for p in t[1])
        if kind == "not":
            return not truthy(self.ev(t[1]))
        if kind == "cond":
            return self.ev(t[2]) if truthy(self.ev(t[1])) else self.ev(t[3])
        if kind == "call":
            args = [self.ev(a) for a in t[2]]
            if t[1] == "round" and len(args) == 1:
                return math.floor(num(args[0], "round") + 0.5)  # Math.round
            if t[1] == "jsonpath" and len(args) == 2 and jskind(args[0]) == "obj":
                m = re.fullmatch(r"\$\.([a-z_]+)", args[1]) if isinstance(args[1], str) else None
                if not m:
                    raise ExprError(f"jsonpath path {args[1]!r}")
                if m.group(1) not in args[0]:
                    raise ExprError(f"/health field {m.group(1)!r} is not in the case")
                return args[0][m.group(1)]
            raise ExprError(f"call {t[1]}({len(args)} args)")
        if kind == "bin":
            op, a, b = t[1], self.ev(t[2]), self.ev(t[3])
            if op in ("==", "!="):
                ka, kb = jskind(a), jskind(b)
                if "null" in (ka, kb):
                    same = ka == kb
                elif ka == kb and ka != "obj":
                    same = a == b
                else:
                    raise ExprError(f"{op} between {ka} and {kb}")
                return same if op == "==" else not same
            a, b = num(a, op), num(b, op)
            if op == "<=":
                return a <= b
            if op == ">":
                return a > b
            if op == "-":
                return a - b
            if b == 0:
                raise ExprError("% by 0")
            return math.fmod(a, b) if isinstance(a, float) or isinstance(b, float) else int(math.fmod(a, b))
        raise ExprError(f"node {kind}")


def refuses(src, values=None):
    """The evaluator FAILS on a form it does not know (6a self-check)."""
    try:
        Panel({"x": parse(src)}, values or {}).var("expression", "x")
    except ExprError:
        return True
    return False


def value(src, values=None):
    return Panel({"x": parse(src)}, values or {}).var("expression", "x")


# Hand-computed JavaScript results, and forms that must be refused.
check(value("1 > 0 ? 'a' : 'b' ? 'c' : 'd'") == "a" and value("0 > 1 ? 'a' : 0 > 1 ? 'b' : 'c'") == "c"
      and value("0 > 1 ? 'a' : 1 > 0 ? 1 > 2 ? 'b' : 'c' : 'd'") == "c",
      "evaluator: ternaries are right-associative, nested in either branch")
check(value("7 - 2 - 1 <= 4") is True and value("!'' == !0") is True and value("`n ${3 % 2} ${round(2.5)}`") == "n 1 3"
      and value("!$(custom:h) ? 'y' : 'n'", {"custom:h": None}) == "y"
      and value("jsonpath($(custom:h), '$.a') == 'x'", {"custom:h": {"a": None}}) is False,
      "evaluator: JavaScript precedence, null, templates, round and % as hand-computed")
not_refused = [s for s in (
    "1 + 2", "1 && 1", "1 || 0", "1 >= 0", "1 < 2", "1 === 1", "-1", "'a' == 1", "true", "null", "!0 > 1",
    "max(1, 2)", "jsonpath($(custom:h), '$.b')", "jsonpath($(custom:h), '$..a')", "$(custom:none)",
    '"dq"', "`${1}`+1", "`a $(custom:h)`", "1 ? 2", "(1", "'\\n'", "$(custom:h) > 0")
    if not refuses(s, {"custom:h": {"a": 1}})]
check(not not_refused, "evaluator: refuses every form, operator, function, variable, coercion and missing "
                       f"field it does not know{': NOT refused ' + repr(not_refused) if not_refused else ''}")

ex_cfg = json.loads(EXPORT.read_text()) if EXPORT.exists() else {"expressionVariables": {}, "pages": {}}
trees, layer_src = {}, {}
for v in ex_cfg["expressionVariables"].values():
    name, src = v["options"]["variableName"], v["entity"]["options"]["expression"]["value"]
    try:
        trees[name] = parse(src)
    except ExprError as e:
        check(False, f"export expression {name} parses: {e}")


def walk(o, path=()):
    if isinstance(o, dict):
        if o.get("isExpression") is True:
            yield path, o["value"]
        for k, x in o.items():
            yield from walk(x, path + (k,))
    elif isinstance(o, list):
        for i, x in enumerate(o):
            yield from walk(x, path + (i,))


n_exprs = 0
for root in ("pages", "triggers"):
    for path, src in walk(ex_cfg.get(root, {}), (root,)):
        n_exprs += 1
        try:
            layer_src[path] = parse(src)
        except ExprError as e:
            check(False, f"export expression at {'/'.join(map(str, path))} parses: {e}")
check(n_exprs > 0 and len(trees) == len(ex_cfg["expressionVariables"]),
      f"every expression in the committed export parses ({len(trees)} variables, {n_exprs} key/trigger fields)")


def key_layer(page, key, layer):
    """The parsed text expression of a key's text layer in the committed export."""
    r, c = divmod(key - 1, 8)
    b = ex_cfg["pages"].get(str(page), {}).get("controls", {}).get(str(r), {}).get(str(c))
    for i, lay in enumerate((b or {}).get("style", {}).get("layers", [])):
        if lay.get("id") == layer:
            p = ("pages", str(page), "controls", str(r), str(c), "style", "layers", i, "text")
            if p in layer_src:
                return layer_src[p]
    check(False, f"page {page} key {key} has an expression {layer}")
    return ("lit", None)


LINES = {"k8_l2": key_layer(1, 8, "text1"), "k8_l3": key_layer(1, 8, "text2"), "k7_l3": key_layer(2, 7, "text2")}
check(key_layer(2, 8, "text1") == LINES["k8_l2"] and key_layer(2, 8, "text2") == LINES["k8_l3"],
      "key 8 has the same line 2 / line 3 on both pages")

# 6b. /health as control writes it: the fields of health_json() in state.rs.
src_state = STATE.read_text()
hj = re.search(r"\n    pub fn health_json\(.*?\n    }\n", src_state, re.S)
HEALTH_FIELDS = set(re.findall(r'"([a-z_]+)":', hj.group(0))) if hj else set()
read = set(re.findall(r"'\$\.([a-z_]+)'", EXPORT.read_text() if EXPORT.exists() else ""))
check(bool(read) and read <= HEALTH_FIELDS,
      f"every /health field the export reads is in health_json(): {sorted(read - HEALTH_FIELDS) or 'all'}")

# 6c. TAKE, by hand from take() in state.rs (key 8 takes every graphic, no
# if_revision): no_show, then clean_on, then, only while some graphic is
# not taken yet, RT (rt.take_block(), which /health's rt_take_block is)
# and the GPU (gpu_slow before not_ready(); /health's gpu_take_block is
# gpu_take_block(), the same order). /health has no "every graphic taken"
# field, so a case says it (all_taken).
TAKE_ORDER = ["no_show", "clean_on", "rt_incomplete", "rt_starting", "gpu_slow", "gpu_unread", "gpu_settling"]
CODES_OF = {"NoShow": ["no_show"], "CleanOn": ["clean_on"], "RtIncomplete": ["rt_incomplete"],
            "RtStarting": ["rt_starting"], "GpuSlow": ["gpu_slow"], "GpuNotReady": ["gpu_unread", "gpu_settling"]}
check([c for v in dedup for c in CODES_OF.get(v, [v])] == TAKE_ORDER
      and all(f'=> "{c}"' in src_state for c in TAKE_ORDER),
      f"the hand-written TAKE order {TAKE_ORDER} is take()'s and each is a Refusal code")
# Key 8's state for each refusal (COMPANION.md §3.1 rows 2-8).
SHOWS = {"no_show": "noshow", "clean_on": "clean", "rt_incomplete": "rtfault", "rt_starting": "rtstart",
         "gpu_slow": "gpuslow", "gpu_unread": "gpuunread", "gpu_settling": "gpusettle"}
ACCEPTED = ("ready", "rtback", "onair")  # never while TAKE is refused
# Refusals take() skips when every graphic is already on air: the panel
# cannot see that, so it keeps showing them (approved, D-079).
SKIPPED_WHEN_ALL_TAKEN = ("rtfault", "rtstart", "gpuslow", "gpuunread", "gpusettle")
NO_ANSWER = "no answer"  # control stale: the press does nothing
ALREADY_TAKEN = "already taken"


def take_result(h, all_taken):
    causes = []
    if h["show"] is None:
        causes.append("no_show")
    if h["output"] == "clean":
        causes.append("clean_on")
    if not all_taken:
        causes += [c for c in (h["rt_take_block"], h["gpu_take_block"]) if c is not None]
    return min(causes, key=TAKE_ORDER.index) if causes else None


# 6d. The cases. BASE: a show loaded, nothing on air, both processes RT
# protected and required, the GPU watch at P0, no alarm.
T0 = 1_800_000_000  # $(internal:time_unix) in every case
BASE = {
    "status": "ok", "revision": 12, "uptime_ms": 600_000, "output": "normal", "show": "basketball",
    "taken": 0, "video_core_connected": True, "render_connected": True,
    "alarms": 0, "alarms_red": 0, "alarms_unseen": 0, "render_missed_pct": 0.0,
    "gpu_mem_clock_mhz": 6500, "gpu_slow": False, "gpu_take_block": None,
    "rt_state": "complete", "rt_required": True, "rt_take_block": None, "rt_took_out_at": None,
    "rt_core": "complete", "rt_core_required": True, "rt_render": "complete", "rt_render_required": True,
}
check(set(BASE) == HEALTH_FIELDS, f"the cases' /health has exactly health_json()'s fields "
      f"(missing {sorted(HEALTH_FIELDS - set(BASE))}, extra {sorted(set(BASE) - HEALTH_FIELDS)})")


def rt(state, required, block, core, core_req, render, render_req):
    """One RT picture, every field written out (6e checks it is one control can report)."""
    return dict(rt_state=state, rt_required=required, rt_take_block=block, rt_core=core,
                rt_core_required=core_req, rt_render=render, rt_render_required=render_req)


SLOW = dict(gpu_slow=True, gpu_mem_clock_mhz=810, gpu_take_block="gpu_slow")
LATCH = dict(rt_took_out_at=590_000)  # control took graphics out for RT
# Each case: (name, /health changes from BASE, what is expected). Expected
# keys: take (the refusal code, None = accepted, NO_ANSWER), k8, k7, k13,
# k24 (states), k8_l2 / k8_l3 / k7_l3 (text), all_taken, allow, real (True:
# the /health is one control can report, 6e checks it; False: one field
# changed on its own to prove what a predicate reads), fresh (s since the
# last answer, default 1).
CASES = [
    # One field per row: what each state binds to. Every other field is BASE.
    ("all clear", {}, dict(take=None, k8="ready", k7="ok", k13="ok", k24="none", k8_l2="ready",
                           k8_l3="on air: 0", k7_l3="core ✓ · render ✓", real=True)),
    ("show null alone", dict(show=None), dict(take="no_show", k8="noshow", k8_l2="NO SHOW", real=True)),
    ("output clean alone", dict(output="clean"), dict(take="clean_on", k8="clean", k8_l2="TAKE refused", real=True)),
    ("rt_take_block rt_incomplete alone", dict(rt_take_block="rt_incomplete"),
     dict(take="rt_incomplete", k8="rtfault", k7="fault", k8_l2="RT FAULT", real=False)),
    ("rt_take_block rt_starting alone", dict(rt_take_block="rt_starting"),
     dict(take="rt_starting", k8="rtstart", k7="start", k8_l2="STARTING", k8_l3="wait a moment", real=False)),
    ("gpu_take_block gpu_slow alone", dict(gpu_take_block="gpu_slow"),
     dict(take="gpu_slow", k8="gpuslow", k13="ok", k8_l2="GPU SLOW", real=False)),
    ("gpu_take_block gpu_unread alone", dict(gpu_take_block="gpu_unread"),
     dict(take="gpu_unread", k8="gpuunread", k13="unread", k8_l2="GPU UNREAD", real=False)),
    ("gpu_take_block gpu_settling alone", dict(gpu_take_block="gpu_settling"),
     dict(take="gpu_settling", k8="gpusettle", k13="settle", k8_l2="GPU SETTLING", real=False)),
    ("rt_took_out_at alone", LATCH, dict(take=None, k8="rtback", k8_l2="RT BACK", real=False)),
    ("taken alone", dict(taken=2), dict(take=None, k8="onair", k8_l2="ON AIR", k8_l3="on air: 2", real=True)),
    ("gpu_slow alone (watch does not refuse TAKE)", dict(gpu_slow=True, gpu_mem_clock_mhz=810),
     dict(take=None, k8="ready", k13="slow", real=True)),
    ("rt_state incomplete alone", dict(rt_state="incomplete"), dict(take=None, k8="ready", k7="amber", real=False)),
    ("rt_state starting alone", dict(rt_state="starting"), dict(take=None, k8="ready", k7="start", real=False)),
    ("rt_state off alone", dict(rt_state="off"), dict(take=None, k8="ready", k7="off", real=False)),
    ("rt_state unknown alone", dict(rt_state="unknown"), dict(take=None, k8="ready", k7="unk", real=False)),
    ("rt_required false alone", dict(rt_required=False), dict(take=None, k8="ready", k7="ok", real=False)),
    ("gpu_mem_clock_mhz null alone", dict(gpu_mem_clock_mhz=None), dict(take=None, k8="ready", k13="none", real=False)),
    ("render_missed_pct alone", dict(render_missed_pct=7.4), dict(take=None, k8="ready", k13="ok", real=True)),
    ("amber alarm alone", dict(alarms=1, alarms_unseen=1), dict(take=None, k8="ready", k24="amber", real=True)),
    ("red alarm alone", dict(alarms=1, alarms_red=1, alarms_unseen=1, status="alarm"),
     dict(take=None, k8="ready", k24="red", real=True)),
    ("render down alone", dict(render_connected=False), dict(take=None, k8="ready", real=False)),
    # NO CONTROL: no answer moved uptime_ms for more than 3 s.
    ("stale 4 s", {}, dict(fresh=4, take=NO_ANSWER, k8="noctl", k7="noctl", k13="noctl", k24="noctl",
                           k8_l2="NO CONTROL", real=True)),
    ("stale 4 s over every refusal", dict(show=None, output="clean", taken=0, **SLOW,
                                          **rt("incomplete", True, "rt_incomplete", "incomplete", True,
                                               "complete", True)),
     dict(fresh=4, take=NO_ANSWER, k8="noctl", k7="noctl", k13="noctl", k24="noctl", real=False)),
    ("answered 3 s ago", {}, dict(fresh=3, take=None, k8="ready", k7="ok", k13="ok", k24="none", real=True)),
    # First match wins, in take()'s order: pairs and triples at once.
    ("no show and clean", dict(show=None, output="clean"), dict(take="no_show", k8="noshow", real=True)),
    ("clean and RT incomplete", dict(output="clean", rt_take_block="rt_incomplete"),
     dict(take="clean_on", k8="clean", k7="fault", real=False)),
    ("clean and GPU slow", dict(output="clean", **SLOW), dict(take="clean_on", k8="clean", k13="slow", real=True)),
    ("RT and GPU block both set: incomplete + slow", dict(rt_take_block="rt_incomplete", gpu_take_block="gpu_slow"),
     dict(take="rt_incomplete", k8="rtfault", k7="fault", real=False)),
    ("RT and GPU block both set: starting + slow", dict(rt_take_block="rt_starting", gpu_take_block="gpu_slow"),
     dict(take="rt_starting", k8="rtstart", k7="start", real=False)),
    ("RT incomplete + GPU unread", dict(rt_take_block="rt_incomplete", gpu_take_block="gpu_unread"),
     dict(take="rt_incomplete", k8="rtfault", k13="unread", real=False)),
    ("RT starting + GPU settling", dict(rt_take_block="rt_starting", gpu_take_block="gpu_settling"),
     dict(take="rt_starting", k8="rtstart", k13="settle", real=False)),
    ("GPU slow over the RT BACK latch", dict(**SLOW, **LATCH, alarms=2, alarms_red=1, alarms_unseen=2, status="alarm"),
     dict(take="gpu_slow", k8="gpuslow", k13="slow", k24="red", real=True)),
    ("GPU settling over the RT BACK latch", dict(gpu_take_block="gpu_settling", **LATCH, alarms=1, alarms_unseen=1),
     dict(take="gpu_settling", k8="gpusettle", k13="settle", real=True)),
    ("RT incomplete over the RT BACK latch", dict(rt_take_block="rt_incomplete", **LATCH),
     dict(take="rt_incomplete", k8="rtfault", real=False)),
    ("RT BACK before ON AIR", dict(taken=1, **LATCH), dict(take=None, k8="rtback", real=False)),
    ("GPU slow with some graphics on air", dict(taken=2, **SLOW),
     dict(take="gpu_slow", k8="gpuslow", k8_l3="on air stays on", real=True)),
    ("no show over clean, RT and GPU", dict(show=None, output="clean", rt_take_block="rt_incomplete",
                                            gpu_take_block="gpu_slow"),
     dict(take="no_show", k8="noshow", real=False)),
    ("clean over RT starting and GPU settling", dict(output="clean", rt_take_block="rt_starting",
                                                     gpu_take_block="gpu_settling"),
     dict(take="clean_on", k8="clean", real=False)),
    ("RT incomplete over GPU unread and the latch", dict(rt_take_block="rt_incomplete", gpu_take_block="gpu_unread",
                                                         **LATCH),
     dict(take="rt_incomplete", k8="rtfault", real=False)),
    # Real pictures with RT and GPU at once.
    ("RT required lost with GPU slow (graphics taken out)",
     dict(**rt("incomplete", True, "rt_incomplete", "incomplete", True, "complete", True), **SLOW, **LATCH,
          alarms=3, alarms_red=2, alarms_unseen=3, status="alarm"),
     dict(take="rt_incomplete", k8="rtfault", k7="fault", k13="slow", k24="red", k7_l3="core ✕ · render ✓",
          k8_l3="graphics out · eng.", real=True)),
    ("render restarting while the GPU settles",
     dict(**rt("starting", True, "rt_starting", "complete", True, "starting", True), gpu_take_block="gpu_settling"),
     dict(take="rt_starting", k8="rtstart", k7="start", k13="settle", k7_l3="core ✓ · render …", real=True)),
    ("core UNPROTECTED (not required) with GPU slow",
     dict(**rt("incomplete", True, None, "incomplete", False, "complete", True), **SLOW),
     dict(take="gpu_slow", k8="gpuslow", k7="amber", k13="slow", k7_l3="not required here", real=True)),
    # Mixed per process (B1: require is per process; B2: STARTING with a take on air).
    ("B1 core refused but not required, render protected",
     dict(**rt("incomplete", True, None, "incomplete", False, "complete", True)),
     dict(take=None, k8="ready", k7="amber", k7_l3="not required here", real=True)),
    ("B1 amber with everything already on air",
     dict(**rt("incomplete", True, None, "incomplete", False, "complete", True), taken=3),
     dict(take=None, all_taken=True, k8="onair", k7="amber", real=True)),
    ("B1 amber core with the render STARTING (required)",
     dict(**rt("incomplete", True, "rt_starting", "incomplete", False, "starting", True)),
     dict(take="rt_starting", k8="rtstart", k7="start", k7_l3="core ✕ · render …", k8_l3="wait a moment",
          real=True)),
    ("B2 core STARTING, a restored take on air, more to take",
     dict(**rt("starting", True, "rt_starting", "starting", True, "complete", True), taken=2),
     dict(take="rt_starting", k8="rtstart", k7="start", k8_l3="on air: 2", k7_l3="core … · render ✓", real=True)),
    ("B2 core STARTING, every graphic already on air",
     dict(**rt("starting", True, "rt_starting", "starting", True, "complete", True), taken=2),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="rtstart", k8_l3="on air: 2", real=True)),
    ("render STARTING but not required",
     dict(**rt("starting", True, None, "complete", True, "starting", False)),
     dict(take=None, k8="ready", k7="start", real=True)),
    ("core FAULT (required), render STARTING (required)",
     dict(**rt("incomplete", True, "rt_incomplete", "incomplete", True, "starting", True)),
     dict(take="rt_incomplete", k8="rtfault", k7="fault", k7_l3="core ✕ · render …", real=True)),
    ("render FAULT (required) took graphics out",
     dict(**rt("incomplete", True, "rt_incomplete", "complete", True, "incomplete", True), **LATCH,
          alarms=2, alarms_red=1, alarms_unseen=2, status="alarm"),
     dict(take="rt_incomplete", k8="rtfault", k7="fault", k7_l3="core ✓ · render ✕", real=True)),
    ("RT recovered after taking graphics out", dict(**LATCH, alarms=1, alarms_unseen=1),
     dict(take=None, k8="rtback", k7="ok", k24="amber", k8_l3="press: graphics in", real=True)),
    ("core off (not required), render protected",
     dict(**rt("complete", True, None, "off", False, "complete", True)),
     dict(take=None, k8="ready", k7="ok", k7_l3="core – · render ✓", real=True)),
    ("RT off in both", dict(**rt("off", False, None, "off", False, "off", False)),
     dict(take=None, k8="ready", k7="off", k7_l3="not configured", real=True)),
    ("core not reported yet, render protected", dict(**rt("unknown", True, None, None, None, "complete", True)),
     dict(take=None, k8="ready", k7="unk", k7_l3="core ? · render ✓", real=True)),
    ("core not reported yet, render STARTING (required)",
     dict(**rt("starting", True, "rt_starting", None, None, "starting", True)),
     dict(take="rt_starting", k8="rtstart", k7="start", k7_l3="core ? · render …", real=True)),
    ("core STARTING (required), render refused (not required), all on air",
     dict(**rt("incomplete", True, "rt_starting", "starting", True, "incomplete", False), taken=1),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="rtstart", k7="start", real=True)),
    # Accepted because every graphic is already taken: the panel still shows
    # the refusal (it cannot see "all taken"), allowed and named, never skipped.
    ("GPU slow, every graphic on air", dict(**SLOW, taken=4),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="gpuslow", k8_l3="on air stays on", real=True)),
    ("GPU unread, every graphic on air", dict(gpu_take_block="gpu_unread", taken=4),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="gpuunread", k13="unread", real=True)),
    ("GPU settling, every graphic on air", dict(gpu_take_block="gpu_settling", taken=4),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="gpusettle", real=True)),
    ("RT incomplete, every graphic on air", dict(rt_take_block="rt_incomplete", taken=4),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="rtfault", real=False)),
    ("a show with no graphics, GPU slow", dict(**SLOW, show="empty"),
     dict(take=None, all_taken=True, allow=ALREADY_TAKEN, k8="gpuslow", real=True)),
    # ...but not for CLEAN or NO SHOW: take() refuses those first.
    ("clean, every graphic on air", dict(output="clean", taken=4),
     dict(take="clean_on", all_taken=True, k8="clean", real=True)),
    ("RT starting, some graphic not on air yet", dict(rt_take_block="rt_starting", taken=4),
     dict(take="rt_starting", k8="rtstart", k8_l3="on air: 4", real=False)),
]


# 6e. A real case is a /health control can write (state.rs RtView::state,
# required, take_block; gpu_take_block; the latch).
def consistent(h, all_taken):
    procs = [(h["rt_core"], h["rt_core_required"]), (h["rt_render"], h["rt_render_required"])]
    if any((s is None) != (r is None) for s, r in procs):
        return "a process with a state but no required, or the reverse"
    known = [(s, r) for s, r in procs if s is not None]
    states = [s for s, _ in known]
    want = ("incomplete" if "incomplete" in states else "starting" if "starting" in states
            else "unknown" if len(known) < 2 else "complete" if "complete" in states else "off")
    block = ("rt_incomplete" if ("incomplete", True) in known else "rt_starting" if ("starting", True) in known
             else None)
    for f, v in (("rt_state", want), ("rt_required", any(r for _, r in known)), ("rt_take_block", block)):
        if h[f] != v:
            return f"{f} {h[f]!r}, its processes give {v!r}"
    if h["gpu_take_block"] == "gpu_slow" and not h["gpu_slow"]:
        return "gpu_take_block gpu_slow without gpu_slow"
    if h["gpu_slow"] and h["gpu_mem_clock_mhz"] is None:
        return "gpu_slow without a clock"
    if h["rt_took_out_at"] is not None and (h["taken"] or not h["alarms"]):
        return "RT BACK latched with graphics on air or without its alarm"
    if (h["status"] == "alarm") != (h["alarms_red"] > 0) or not h["alarms_unseen"] <= h["alarms"] >= h["alarms_red"]:
        return "alarm counts"
    if h["show"] is None and h["taken"]:
        return "graphics on air without a show"
    if all_taken and not h["taken"] and h["show"] != "empty":
        return "all taken with nothing on air"
    return None


def evaluate(h, fresh):
    p = Panel(trees, {"custom:nt_health": h, "internal:time_unix": T0, "custom:nt_fresh": T0 - fresh})
    out = {k: p.var("expression", f"nt_{k}") for k in ("k8", "k7", "k13", "k24")}
    out.update({k: p.ev(t) for k, t in LINES.items()})
    return out


def judge(take, k8, all_taken, allow):
    """Why this TAKE outcome and key-8 state may not go together, or None."""
    if allow is not None and (take is not None or not all_taken):
        return "allow given where TAKE is not accepted for an already-taken show"
    if take == NO_ANSWER:
        return None if k8 == "noctl" else "control is stale but key 8 is not NO CONTROL"
    if k8 == "noctl":
        return "NO CONTROL while control answers"
    if take is not None:
        return None if k8 == SHOWS[take] else f"TAKE refuses {take}, key 8 must be {SHOWS[take]}"
    if k8 in ACCEPTED:
        return None if allow is None else "allow given but the panel shows no refusal"
    if allow == ALREADY_TAKEN and all_taken and k8 in SKIPPED_WHEN_ALL_TAKEN:
        return None
    return f"TAKE accepts but key 8 shows {k8} (not an allowed already-taken refusal)"


seen8 = set()
for name, change, want in CASES:
    unknown = set(change) - set(BASE)
    if unknown:
        check(False, f"case {name!r}: no /health field {sorted(unknown)}")
        continue
    h = dict(BASE, **change)
    all_taken = want.get("all_taken", False)
    if want.get("real"):
        why = consistent(h, all_taken)
        if why:
            check(False, f"case {name!r} is not a /health control can write: {why}")
    if want["take"] != NO_ANSWER and want["take"] != take_result(h, all_taken):
        check(False, f"case {name!r}: expected TAKE {want['take']} but take() as written in 6c gives "
                     f"{take_result(h, all_taken)}")
    try:
        got = evaluate(h, want.get("fresh", 1))
    except ExprError as e:
        check(False, f"case {name!r}: evaluator: {e}")
        continue
    seen8.add(got["k8"])
    bad = [f"{k} {got[k]!r} != {want[k]!r}" for k in got if k in want and got[k] != want[k]]
    why = judge(want["take"], got["k8"], all_taken, want.get("allow"))
    check(not bad and why is None,
          f"case {name!r}: TAKE {want['take'] or 'accepted'}, key 8 {got['k8']}"
          + (f" ({want['allow']}, allowed)" if want.get("allow") else "")
          + (": " + "; ".join(bad + ([why] if why else [])) if bad or why else ""))
check(seen8 == set(SHOWS.values()) | {"noctl", "rtback", "onair", "ready"},
      f"the cases reach every key-8 state: {sorted(seen8)}")

# 6f. Every combination of the fields TAKE and key 8 read, against take()
# as written in 6c and the panel rule of COMPANION.md §3.1 (the refusal
# take() would give while something is not taken yet, else RT BACK, ON AIR,
# ready).
combos, allowed, unsafe = 0, 0, []
for show, output, rtb, gpb, latch, (taken, all_taken) in itertools.product(
        ("basketball", None), ("normal", "clean"), (None, "rt_incomplete", "rt_starting"),
        (None, "gpu_slow", "gpu_unread", "gpu_settling"), (None, 590_000), ((0, False), (2, False), (2, True))):
    h = dict(BASE, show=show, output=output, rt_take_block=rtb, gpu_take_block=gpb, rt_took_out_at=latch, taken=taken)
    combos += 1
    strict, actual = take_result(h, False), take_result(h, all_taken)
    want8 = SHOWS[strict] if strict else "rtback" if latch else "onair" if taken else "ready"
    try:
        k8 = evaluate(h, 1)["k8"]
    except ExprError as e:
        unsafe.append(f"{h}: evaluator: {e}")
        continue
    if actual is None and k8 in SKIPPED_WHEN_ALL_TAKEN:
        allowed += 1
    why = judge(actual, k8, all_taken, ALREADY_TAKEN if all_taken and actual is None and k8 not in ACCEPTED else None)
    if k8 != want8 or why:
        unsafe.append(f"show={show} output={output} rt_take_block={rtb} gpu_take_block={gpb} "
                      f"rt_took_out_at={latch} taken={taken} all_taken={all_taken}: key 8 {k8}, "
                      f"expected {want8}, TAKE {actual or 'accepted'}{': ' + why if why else ''}")
for u in unsafe[:6]:
    print("     " + u)
check(not unsafe, f"sweep: {combos} combinations of show/output/rt_take_block/gpu_take_block/latch/taken, "
                  f"{allowed} already-taken refusals allowed, {len(unsafe)} wrong")

if fails:
    print(f"companion-panel-selftest: {len(fails)} FAILED", file=sys.stderr)
    sys.exit(1)
print("companion-panel-selftest: OK")
