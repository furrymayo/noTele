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

Exit 0 = all pass; 1 = a failure (each printed).
"""
import importlib.util
import json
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

if fails:
    print(f"companion-panel-selftest: {len(fails)} FAILED", file=sys.stderr)
    sys.exit(1)
print("companion-panel-selftest: OK")
