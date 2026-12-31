#!/usr/bin/env python3
"""scripts/companion-panel.py: writes the first-use basketball Stream Deck
panel (docs/control/COMPANION.md, card M5-10 layout) as a Bitfocus
Companion 5.1 full-configuration export, with the approved D-075 operator
feedback (docs/DECISIONS.md D-079; design d075-rt-alarm, Caleb's Q1-Q4):

  key 8  TAKE (both pages) shows why TAKE would be refused before it is
         pressed, in control's own take() order: NO CONTROL > NO SHOW >
         CLEAN > RT FAULT > STARTING > GPU SLOW > GPU UNREAD >
         GPU SETTLING > RT BACK > ready / ON AIR;
  key 7  RT (page 2): PROTECTED, STARTING, FAULT, UNPROTECTED, OFF,
         NO REPORT, with core / render per process;
  key 13 GPU (page 2): the memory clock, SLOW, UNREAD, SETTLING;
  key 24 SEEN (page 2): red while a red alarm is open, amber for amber
         only, grey when none; the press acknowledges every alarm;
  keys 16 OUT, 32 CLEAN (both pages), 31 NORMAL (page 2, 1 s hold),
  29 / 1 page keys.

Everything is read from one `GET /api/v1/health` a second (a Companion
interval trigger: Companion's timer ticks once a second, so 1 s is its
shortest interval) into the custom variable `nt_health`; expression
variables (`$(expression:nt_k8)` ...) hold each key's state, and each key's
text and colours are expressions on them. Control has not answered for
more than 3 s (`nt_fresh` is when /health's `uptime_ms` last moved): every
feedback key reads NO CONTROL.

No secret is written: the bearer token is the custom variable `nt_token`,
empty here; set its value (not its default) once in Companion
(Variables > Custom Variables), or leave it empty on a token-less
loopback bind.

  python3 scripts/companion-panel.py [--base-url URL] [--out FILE]

URL defaults to http://127.0.0.1:8750/api/v1; FILE to
docs/control/notele-basketball.companionconfig. Plain JSON: Companion's
Import / Export page reads it as it is.
"""
import argparse
import json
import sys

COMPANION_BUILD = "5.1.3+10036-stable-93ea3fa61c"
CONN = "noteleHttpConnection01"

# MB-05d palette (design d075rt/rt.js, KC/KAMB/KRED/KGRN/KGRY).
DARK, GREY, DIM, RED = 0x1B1D21, 0x4A4F57, 0x2A2D33, 0xC8102E
AMBER, DISP, NAV, TAKEBG = 0xE0A100, 0x111318, 0x2B3340, 0xE9ECEF
RED_DARK = 0x7A0A1C
FG_DARK, FG_WHITE, FG_DIM, FG_DISP, FG_NAV, FG_TAKE = (
    0xE8E8E8, 0xFFFFFF, 0x8A8F98, 0xD6E2FF, 0xCFD8E6, 0x0B0D10)
KAMB, KRED, KGRN, KGRY, KPINK = 0xFFD34D, 0xFF6B6B, 0x5BE37D, 0x9AA3AD, 0xFFB3B0
TAKE_GREEN, TAKE_RED, TAKE_AMBER = 0x1F8A3B, 0xC8102E, 0x9A6A00


def jp(field):
    """One /health field, from the last poll."""
    return f"jsonpath($(custom:nt_health), '$.{field}')"


def q(s):
    return "'" + s.replace("\\", "\\\\").replace("'", "\\'") + "'"


def lit(v):
    return q(v) if isinstance(v, str) else str(v)


def chain(var, table, field, default):
    """Expression: table[var][field] (a string or number literal, or an
    expression given as ('expr', text)), default when no row matches."""
    out = lit(default) if not isinstance(default, tuple) else default[1]
    for state, row in reversed(list(table.items())):
        v = row[field]
        v = v[1] if isinstance(v, tuple) else lit(v)
        out = f"{var} == {q(state)} ? {v} : ({out})"
    return out


OK = "$(expression:nt_ok)"

def mark(field):
    """One process's RT state as a glyph."""
    out = "'?'"
    for st, m in reversed((("complete", "✓"), ("starting", "…"), ("incomplete", "✕"), ("off", "–"))):
        out = f"{jp(field)} == {q(st)} ? {q(m)} : {out}"
    return out


# Companion's `+` is numeric (stringConcatenation off), so every string
# is a template literal.
# Each expression variable: name -> (description, expression).
TAKEN = jp("taken")
EXPRESSIONS = {
    "nt_ok": (
        "control answered /health in the last 3 s (uptime_ms moved)",
        "$(internal:time_unix) - $(custom:nt_fresh) <= 3",
    ),
    # Key 8: control's take() order (design §2.1 rows 1-10).
    "nt_k8": (
        "key 8 TAKE state, first match wins",
        f"!{OK} ? 'noctl' : "
        f"!{jp('show')} ? 'noshow' : "
        f"{jp('output')} == 'clean' ? 'clean' : "
        f"{jp('rt_take_block')} == 'rt_incomplete' ? 'rtfault' : "
        f"{jp('rt_take_block')} == 'rt_starting' ? 'rtstart' : "
        f"{jp('gpu_take_block')} == 'gpu_slow' ? 'gpuslow' : "
        f"{jp('gpu_take_block')} == 'gpu_unread' ? 'gpuunread' : "
        f"{jp('gpu_take_block')} == 'gpu_settling' ? 'gpusettle' : "
        f"{jp('rt_took_out_at')} ? 'rtback' : "
        f"{TAKEN} > 0 ? 'onair' : 'ready'",
    ),
    "nt_onair": ("'on air: N' (key 8 line 3)", f"`on air: ${{{TAKEN}}}`"),
    # Key 7 (design §2.2; B1: red FAULT from rt_take_block, amber
    # UNPROTECTED from rt_state with a null take_block).
    "nt_k7": (
        "key 7 RT state",
        f"!{OK} ? 'noctl' : "
        f"{jp('rt_take_block')} == 'rt_incomplete' ? 'fault' : "
        f"{jp('rt_take_block')} == 'rt_starting' ? 'start' : "
        f"{jp('rt_state')} == 'incomplete' ? 'amber' : "
        f"{jp('rt_state')} == 'starting' ? 'start' : "
        f"{jp('rt_state')} == 'complete' ? 'ok' : "
        f"{jp('rt_state')} == 'off' ? 'off' : 'unk'",
    ),
    "nt_rtproc": (
        "key 7 line 3: each process (complete, starting, incomplete, off, no report)",
        "`core ${" + mark("rt_core") + "} · render ${" + mark("rt_render") + "}`",
    ),
    # Key 13: the GPU watch.
    "nt_k13": (
        "key 13 GPU state",
        f"!{OK} ? 'noctl' : "
        f"{jp('gpu_slow')} ? 'slow' : "
        f"{jp('gpu_take_block')} == 'gpu_unread' ? 'unread' : "
        f"{jp('gpu_take_block')} == 'gpu_settling' ? 'settle' : "
        f"!{jp('gpu_mem_clock_mhz')} ? 'none' : 'ok'",
    ),
    "nt_mhz": ("key 13 line 2: the memory clock", f"`${{{jp('gpu_mem_clock_mhz')}}} MHz`"),
    "nt_missed": (
        "key 13 line 3: frames without graphics, when the render reports any",
        f"{jp('render_missed_pct')} > 0 ? `missed ${{round({jp('render_missed_pct')})}} %` : 'frames ok'",
    ),
    # Key 24: alarms.
    "nt_k24": (
        "key 24 SEEN state",
        f"!{OK} ? 'noctl' : "
        f"{jp('alarms_red')} > 0 ? 'red' : {jp('alarms')} > 0 ? 'amber' : 'none'",
    ),
    "nt_unseen": ("key 24 line 2", f"`${{{jp('alarms_unseen')}}} new`"),
}

# Key 8 rows (design §2.1, mockup TK): bg, fg, line 1, line 2, its colour, line 3, its colour.
E = lambda name: ("e", f"$(expression:{name})")  # noqa: E731
BLINK = ("e", f"($(internal:time_unix) % 2 == 0 ? {RED} : {RED_DARK})")
K8 = {
    "noctl": dict(bg=DARK, l1="TAKE", l2="NO CONTROL", c2=KRED, l3="keys do nothing", c3=FG_DARK, fg=FG_DARK, border=0x888888),
    "noshow": dict(bg=DIM, l1="TAKE", l2="NO SHOW", c2=KRED, l3="load a show", c3=FG_DIM, fg=FG_DIM, border=0),
    "clean": dict(bg=BLINK, l1="CLEAN IS ON", l2="TAKE refused", c2=FG_WHITE, l3="NORMAL p2 (hold)", c3=FG_WHITE, fg=FG_WHITE, border=0),
    "rtfault": dict(bg=DIM, l1="TAKE", l2="RT FAULT", c2=KRED, l3="graphics out · eng.", c3=KPINK, fg=FG_DIM, border=0),
    # B2: under STARTING what is on air stays on, and line 3 says so.
    "rtstart": dict(bg=DIM, l1="TAKE", l2="STARTING", c2=KAMB, l3=("e", f"{TAKEN} > 0 ? $(expression:nt_onair) : 'wait a moment'"), c3=FG_DIM, fg=FG_DIM, border=0),
    "gpuslow": dict(bg=DIM, l1="TAKE", l2="GPU SLOW", c2=KRED, l3="on air stays on", c3=FG_DIM, fg=FG_DIM, border=0),
    "gpuunread": dict(bg=DIM, l1="TAKE", l2="GPU UNREAD", c2=KRED, l3="tell engineering", c3=FG_DIM, fg=FG_DIM, border=0),
    "gpusettle": dict(bg=DIM, l1="TAKE", l2="GPU SETTLING", c2=KAMB, l3="wait a moment", c3=FG_DIM, fg=FG_DIM, border=0),
    "rtback": dict(bg=TAKEBG, l1="TAKE", l2="RT BACK", c2=TAKE_AMBER, l3="press: graphics in", c3=FG_TAKE, fg=FG_TAKE, border=0),
    "onair": dict(bg=TAKEBG, l1="TAKE", l2="ON AIR", c2=TAKE_RED, l3=E("nt_onair"), c3=FG_TAKE, fg=FG_TAKE, border=0),
    "ready": dict(bg=TAKEBG, l1="TAKE", l2="ready", c2=TAKE_GREEN, l3=E("nt_onair"), c3=FG_TAKE, fg=FG_TAKE, border=0),
}
K7 = {
    "noctl": dict(bg=DARK, l1="RT", l2="NO CONTROL", c2=KRED, l3="", c3=FG_DISP, fg=FG_DISP, border=0x888888),
    "ok": dict(bg=DISP, l1="RT", l2="PROTECTED", c2=KGRN, l3=E("nt_rtproc"), c3=FG_DISP, fg=FG_DISP, border=0),
    "start": dict(bg=DISP, l1="RT", l2="STARTING", c2=KAMB, l3=E("nt_rtproc"), c3=FG_DISP, fg=FG_DISP, border=0),
    "fault": dict(bg=DISP, l1="RT", l2="FAULT", c2=KRED, l3=E("nt_rtproc"), c3=KPINK, fg=FG_DISP, border=0),
    "amber": dict(bg=DISP, l1="RT", l2="UNPROTECTED", c2=KAMB, l3="not required here", c3=FG_DISP, fg=FG_DISP, border=0),
    "off": dict(bg=DISP, l1="RT", l2="OFF", c2=KGRY, l3="not configured", c3=FG_DISP, fg=FG_DISP, border=0),
    "unk": dict(bg=DISP, l1="RT", l2="NO REPORT", c2=KGRY, l3=E("nt_rtproc"), c3=FG_DISP, fg=FG_DISP, border=0),
}
K13 = {
    "noctl": dict(bg=DARK, l1="GPU", l2="NO CONTROL", c2=KRED, l3="", c3=FG_DISP, fg=FG_DISP, border=0x888888),
    "slow": dict(bg=DISP, l1="GPU", l2=E("nt_mhz"), c2=KRED, l3="SLOW · tell eng.", c3=KPINK, fg=FG_DISP, border=0),
    "unread": dict(bg=DISP, l1="GPU", l2="UNREAD", c2=KRED, l3="tell engineering", c3=FG_DISP, fg=FG_DISP, border=0),
    "settle": dict(bg=DISP, l1="GPU", l2=E("nt_mhz"), c2=KAMB, l3="settling", c3=FG_DISP, fg=FG_DISP, border=0),
    "none": dict(bg=DISP, l1="GPU", l2="NO WATCH", c2=KGRY, l3="", c3=FG_DISP, fg=FG_DISP, border=0),
    "ok": dict(bg=DISP, l1="GPU", l2=E("nt_mhz"), c2=KGRN, l3=E("nt_missed"), c3=FG_DISP, fg=FG_DISP, border=0),
}
K24 = {
    "noctl": dict(bg=DARK, l1="SEEN", l2="NO CONTROL", c2=KRED, l3="", c3=FG_DARK, fg=FG_DARK, border=0x888888),
    "red": dict(bg=RED, l1="SEEN", l2=E("nt_unseen"), c2=FG_WHITE, l3="red alarm open", c3=FG_WHITE, fg=FG_WHITE, border=0),
    "amber": dict(bg=AMBER, l1="SEEN", l2=E("nt_unseen"), c2=0x111111, l3="amber only", c3=0x111111, fg=0x111111, border=0),
    "none": dict(bg=GREY, l1="SEEN", l2="0 alarms", c2=FG_WHITE, l3="", c3=FG_WHITE, fg=FG_WHITE, border=0),
}


class Ids:
    def __init__(self):
        self.n = 0

    def __call__(self, kind):
        self.n += 1
        return f"nt{kind}{self.n:0{19 - len(kind)}d}"[:21]


ID = Ids()


def opt(v, expr=False):
    return {"value": v, "isExpression": expr}


# The bearer header, an expression on `nt_token` (Companion 5.1.3 sent a
# plain `$(custom:...)` in generic-http's header field unparsed: 401).
AUTH = opt('`{"Authorization": "Bearer ${$(custom:nt_token)}"}`', True)


def prop(v):
    """A layer property: a literal, or ('e', expression)."""
    if isinstance(v, tuple):
        return opt(v[1], True)
    return opt(v)


def box(bg, border):
    return {
        "id": "box0", "name": "Background", "usage": "auto", "type": "box",
        "pinnedProperties": ["color"],
        "enabled": opt(True), "opacity": opt(100),
        "x": opt(0), "y": opt(0), "width": opt(100), "height": opt(100), "rotation": opt(0),
        "color": prop(bg), "cornerRadius": opt(0),
        "borderWidth": prop(border[0]), "borderColor": prop(border[1]), "borderPosition": opt("inside"),
    }


def text(lid, txt, color, y, h, size, weight="bold"):
    return {
        "id": lid, "name": "Text", "usage": "auto", "type": "text",
        "pinnedProperties": ["text", "fontsize", "fontsizeAllowShrink", "color", "halign", "valign"],
        "enabled": opt(True), "opacity": opt(100),
        "x": opt(0), "y": opt(y), "width": opt(100), "height": opt(h), "rotation": opt(0),
        "text": prop(txt), "color": prop(color),
        "halign": opt("center"), "valign": opt("center"),
        "fontsize": opt(size), "fontsizeAllowShrink": opt(True),
        "font": opt("companion-sans"), "weight": opt(weight), "styles": opt([]),
        "outlineColor": opt(4278190080),
    }


def canvas():
    return {"id": "canvas", "name": "Canvas", "usage": "auto", "type": "canvas",
            "decoration": opt("border"), "showStatusIcons": opt("none")}


def field_expr(var, table, field, literal_default):
    """A layer property from a state table: a literal when every row
    agrees, else an expression chain on the state variable."""
    vals = {json.dumps(r[field]) for r in table.values()}
    if len(vals) == 1:
        return next(iter(table.values()))[field]
    tbl = {s: {field: (r[field] if not isinstance(r[field], tuple) else ("e", r[field][1]))} for s, r in table.items()}
    return ("e", chain(var, tbl, field, literal_default))


def state_layers(var, table):
    first = next(iter(table.values()))
    bw = field_expr(var, {s: {"b": 3 if r["border"] else 0} for s, r in table.items()}, "b", 0)
    bc = field_expr(var, {s: {"b": r["border"]} for s, r in table.items()}, "b", 0)
    return [
        canvas(),
        box(field_expr(var, table, "bg", first["bg"]), (bw, bc)),
        # fontsize is a percentage of the layer's height (shrinks to fit).
        text("text0", field_expr(var, table, "l1", first["l1"]), field_expr(var, table, "fg", first["fg"]), 3, 27, 80),
        text("text1", field_expr(var, table, "l2", ""), field_expr(var, table, "c2", 0xFFFFFF), 31, 36, 85),
        text("text2", field_expr(var, table, "l3", ""), field_expr(var, table, "c3", 0xFFFFFF), 68, 29, 75, "normal"),
    ]


def static_layers(bg, fg, l1, l2=""):
    return [canvas(), box(bg, (0, 0)),
            text("text0", l1, fg, 8 if l2 else 0, 48 if l2 else 100, 75 if l2 else 34),
            text("text1", l2, fg, 58, 34, 70, "normal")]


def http_post(path):
    return {
        "id": ID("act"), "definitionId": "post", "connectionId": CONN,
        "options": {
            "url": opt(path), "body": opt("{}"),
            "header": AUTH,
            "contenttype": opt("application/json"),
            "jsonResultDataVariable": opt(""), "result_stringify": opt(True), "statusCodeVariable": opt(""),
        },
        "upgradeIndex": 3, "type": "action",
    }


def internal(defn, options, children=None):
    a = {"id": ID("act"), "definitionId": defn, "connectionId": "internal",
         "options": {k: opt(v) for k, v in options.items()}, "type": "action"}
    if children is not None:
        a["children"] = {"default": children}
    return a


def set_var(name, expression):
    """Companion 5.1 `custom_variable_set_value`, its value an expression."""
    return {"id": ID("act"), "definitionId": "custom_variable_set_value", "connectionId": "internal",
            "options": {"name": opt(name), "create": opt(False), "value": opt(expression, True)},
            "type": "action"}


def button(layers, down=(), held=None, notes=""):
    sets = {"down": list(down), "up": []}
    run_while_held = []
    if held:
        ms, acts = held
        sets[str(ms)] = list(acts)
        run_while_held = [ms]
    return {
        "type": "button-layered",
        "style": {"layers": layers},
        "options": {"stepProgression": "auto", "stepExpression": "", "rotaryActions": False,
                    "canModifyStyleInApis": False, "notes": notes},
        "feedbacks": [],
        "steps": {"0": {"action_sets": sets, "options": {"runWhileHeld": run_while_held}}},
        "localVariables": [],
    }


def rc(key):
    return (key - 1) // 8, (key - 1) % 8


def page(pid, name, keys):
    controls = {}
    for key, b in keys.items():
        r, c = rc(key)
        controls.setdefault(str(r), {})[str(c)] = b
    return {"id": pid, "name": name, "controls": controls,
            "gridSize": {"minColumn": 0, "maxColumn": 7, "minRow": 0, "maxRow": 3}, "pageVariables": []}


def build(base_url):
    take = lambda: button(state_layers("$(expression:nt_k8)", K8), [http_post("/take")],  # noqa: E731
                          notes="TAKE: line 2 says why control would refuse it (D-079, design d075-rt-alarm 2.1)")
    out = lambda: button(static_layers(GREY, FG_WHITE, "OUT", "all graphics"), [http_post("/out")])  # noqa: E731
    clean = lambda: button(static_layers(RED, FG_WHITE, "CLEAN"), [http_post("/output/clean")],  # noqa: E731
                           notes="Emergency: never refused, one press")
    p1 = {
        8: take(), 16: out(), 32: clean(),
        29: button(static_layers(NAV, FG_NAV, "PAGE 2 ▸"), [internal("set_page", {"surfaceId": "self", "page": 2})]),
    }
    p2 = {
        1: button(static_layers(NAV, FG_NAV, "◀ PAGE 1"), [internal("set_page", {"surfaceId": "self", "page": 1})]),
        7: button(state_layers("$(expression:nt_k7)", K7), notes="RT display key (no request)"),
        8: take(),
        13: button(state_layers("$(expression:nt_k13)", K13), notes="GPU display key (no request)"),
        16: out(),
        24: button(state_layers("$(expression:nt_k24)", K24), [http_post("/alarms/ack")]),
        31: button(static_layers(AMBER, 0x111111, "NORMAL", "hold 1 s"), held=(1000, [http_post("/output/normal")]),
                   notes="Back to normal mix after CLEAN; fires after a 1 s hold"),
        32: clean(),
    }
    poll = internal("action_group", {"execution_mode": "sequential"}, [
        {
            "id": ID("act"), "definitionId": "get", "connectionId": CONN,
            "options": {
                "url": opt("/health"),
                "header": AUTH,
                "jsonResultDataVariable": opt("nt_health"), "result_stringify": opt(False),
                "statusCodeVariable": opt(""),
            },
            "upgradeIndex": 3, "type": "action",
        },
        set_var("nt_fresh", f"{jp('uptime_ms')} != $(custom:nt_up) ? $(internal:time_unix) : $(custom:nt_fresh)"),
        set_var("nt_up", jp("uptime_ms")),
    ])
    custom = {
        "nt_health": ("noTele: the last GET /api/v1/health (JSON)", ""),
        "nt_up": ("noTele: uptime_ms of the last answer", ""),
        "nt_fresh": ("noTele: when uptime_ms last moved (unix s)", 0),
        "nt_token": ("noTele: the bearer token (set its value here, never in an export)", ""),
    }
    exprs = {}
    for i, (name, (desc, expr)) in enumerate(EXPRESSIONS.items()):
        exprs[ID("expr")] = {
            "type": "expression-variable",
            "options": {"variableName": name, "description": desc, "sortOrder": i, "notes": ""},
            "entity": {"type": "feedback", "id": ID("ent"), "definitionId": "expression_value",
                       "connectionId": "internal", "options": {"expression": opt(expr)}},
            "localVariables": [],
        }
    return {
        "version": 12, "type": "full", "companionBuild": COMPANION_BUILD,
        "pages": {"1": page("noteleBasketballPage1", "noTele LIVE", p1),
                  "2": page("noteleBasketballPage2", "noTele ENGINEERING", p2)},
        "triggers": {
            "noteleHealthPollTrig1": {
                "type": "trigger",
                "options": {"name": "noTele: poll /health every second", "enabled": True, "sortOrder": 0},
                "actions": [poll], "condition": [],
                "events": [{"id": "noteleHealthPollEvnt1", "type": "interval", "enabled": True,
                            "options": {"seconds": 1}}],
                "localVariables": [],
            }
        },
        "triggerCollections": [],
        "custom_variables": {
            n: {"description": d, "defaultValue": v, "persistCurrentValue": n == "nt_token", "sortOrder": i}
            for i, (n, (d, v)) in enumerate(custom.items())
        },
        "customVariablesCollections": [],
        "expressionVariables": exprs,
        "expressionVariablesCollections": [],
        "instances": {
            CONN: {
                "moduleInstanceType": "connection", "moduleId": "generic-http", "moduleVersionId": "3.2.0",
                "updatePolicy": "stable", "sortOrder": 0, "label": "noTele", "isFirstInit": False,
                "config": {"prefix": base_url, "proxyAddress": "", "authType": "none", "authUser": "",
                           "rejectUnauthorized": True, "insecureHTTPParser": False},
                "lastUpgradeIndex": 3, "enabled": True,
            }
        },
        "connectionCollections": [],
        "surfaces": {}, "surfaceGroups": {}, "surfacesRemote": {},
        "imageLibrary": [], "imageLibraryCollections": [],
    }


def main():
    ap = argparse.ArgumentParser(description="Writes the noTele basketball Companion panel.")
    ap.add_argument("--base-url", default="http://127.0.0.1:8750/api/v1")
    ap.add_argument("--out", default="docs/control/notele-basketball.companionconfig")
    a = ap.parse_args()
    if not a.base_url.startswith(("http://", "https://")) or not a.base_url.endswith("/api/v1"):
        print("companion-panel: --base-url must be http(s)://HOST:PORT/api/v1", file=sys.stderr)
        return 2
    with open(a.out, "w", encoding="utf-8") as f:
        json.dump(build(a.base_url), f, indent=1, ensure_ascii=False)
        f.write("\n")
    print(f"companion-panel: wrote {a.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
