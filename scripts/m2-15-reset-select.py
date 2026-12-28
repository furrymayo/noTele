#!/usr/bin/env python3
"""D-061 selection for the M2-15 reset tuning rows. Stdlib only.

usage:
  m2-15-reset-select.py eligibility OUT PROTOCOL [REPAIR]  support eligibility per row (D-061 (d))
  m2-15-reset-select.py manifest OUT PROTOCOL              sweep manifest: support-eligible rows
  m2-15-reset-select.py select OUT PROTOCOL [REPAIR]       cross-check (e), eligibility (f),
                                                           objective/tie-break (g), NBA (h), stop (i)

REPAIR is `data/keyer/m2-15-repair-protocol.json` (D-066). Without it every rule
is D-061's as run in R21 to R25. With it: the regression-shaped rows
(`<court>-<occl|gloss>-<seed>`) join the basis as their own groups (D-066 (c)),
and the objective first counts the rows with no on-air footprint (D-066 (d)).

Writes OUT/eligibility.json and OUT/selection.json. Never edits presets.
"""
import json
import math
import os
import sys
from pathlib import Path

P_MAX, H_MAX, AVAIL_MIN = 0.005, 0.02, 0.90
GATED = ("ncaa", "nfhs")
REPAIR_SUBS = ("occl", "gloss")


def load(path):
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def atomic(path, value):
    tmp = str(path) + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(value, f, indent=1, sort_keys=True)
        f.write("\n")
    os.replace(tmp, path)


def ratio(a, b):
    return a / b if b > 0 else 0.0


def rows(out):
    return sorted(p.stem for p in (Path(out) / "status").glob("*.json"))


def recipe_of(protocol, row_id, repair=None):
    if repair is not None and is_repair_row(row_id):
        return repair_rows(repair)[row_id]
    return protocol["recipes"][int(row_id.rsplit("-r", 1)[1])]


def is_repair_row(row_id):
    """`<court>-<occl|gloss>-<seed>` (D-066 (b)); first-use rows are `<court>-<A|B>-r<n>`."""
    parts = row_id.split("-")
    return len(parts) == 3 and parts[1] in REPAIR_SUBS


def repair_rows(repair):
    return {r["id"]: r for r in repair["rows"]}


def group_of(row_id):
    """The row's group within its court: its end (D-061 (f)) or its sub-suite (D-066 (c))."""
    return row_id.split("-")[1]


def eligibility(out, protocol, repair=None):
    e = protocol["eligibility"]
    result = {}
    for row in rows(out):
        st = load(Path(out) / "status" / f"{row}.json")
        reasons = []
        if is_repair_row(row) and repair is None:
            reasons.append("regression-shaped row without the repair protocol (D-066)")
        # Regression-shaped rows have no calibration and no view check: they
        # are drawn with the truth camera, as the regression rows are (D-066 (b)).
        keys = ("render", "capture") if is_repair_row(row) else (
            "calibration", "render", "views", "capture")
        for key in keys:
            if st.get(key) != "ok":
                reasons.append(f"{key}: {st.get(key, 'missing')}")
        probe_path = Path(out) / "probe" / f"{row}.json"
        probe = load(probe_path) if probe_path.exists() else None
        if not reasons and probe is None:
            reasons.append("probe missing")
        if probe is not None:
            fp = probe["footprint_px"]
            if fp <= 0:
                reasons.append("no footprint")
            if probe["ordinary_floor_fraction"] < e["min_ordinary_non_reflection_floor_weight_over_footprint"]:
                reasons.append("ordinary floor %.4f < %.2f" % (
                    probe["ordinary_floor_fraction"],
                    e["min_ordinary_non_reflection_floor_weight_over_footprint"]))
            if probe["player_fraction"] < e["min_occluder_weight_over_footprint"]:
                reasons.append("player fraction %.5f < %.3f" % (
                    probe["player_fraction"], e["min_occluder_weight_over_footprint"]))
            if probe["player_weight"] < e["min_occluder_weight_pixels"]:
                reasons.append("player weight %.0f < %d px" % (
                    probe["player_weight"], e["min_occluder_weight_pixels"]))
            if is_repair_row(row) and repair is None:
                gloss = 0.0  # already ineligible above
            else:
                gloss = recipe_of(protocol, row, repair)["gloss"]
            if gloss >= e["reflection_weight_required_gloss_at_least"] and \
                    probe["reflection_weight"] < e["min_reflection_weight_pixels"]:
                reasons.append("reflection weight %.0f < %d px at gloss %.1f" % (
                    probe["reflection_weight"], e["min_reflection_weight_pixels"], gloss))
        result[row] = {"eligible": not reasons, "reasons": reasons, "probe": probe}
        status = Path(out) / "status" / f"{row}.json"
        st["eligible"] = "yes" if not reasons else "no"
        atomic(status, st)
    atomic(Path(out) / "eligibility.json", result)
    for row, r in result.items():
        print(row, "eligible" if r["eligible"] else "INELIGIBLE: " + "; ".join(r["reasons"]))
    return result


def manifest(out, protocol):
    del protocol
    entries = []
    for row in rows(out):
        st = load(Path(out) / "status" / f"{row}.json")
        if st.get("eligible") != "yes":
            continue
        if is_repair_row(row):
            # Drawn with the truth camera from the captured plate directory,
            # exactly as `eval matte <sub-suite> --plates` draws a regression row.
            entries.append({
                "id": row,
                "clip": str(Path(out) / "played" / row),
                "plates": str(Path(out) / "plates"),
            })
            continue
        entries.append({
            "id": row,
            "clip": str(Path(out) / "played" / row),
            "venue": str(Path(out) / "venues" / row / "court.toml"),
            "shot": st["shot"],
            "graphics": str(Path(out) / "graphics" / f"{row}.toml"),
        })
    print(json.dumps({"rows": entries}, indent=1))


def metrics(s):
    fp = s["footprint"]
    return {
        "P_raw": ratio(s["painted"], fp),
        "H_raw": ratio(s["holes"], fp),
        "P_on": ratio(s["on_air_painted"], s["on_air_footprint"]),
        "H_on": ratio(s["on_air_holes"], s["on_air_footprint"]),
        "P_out": ratio(s["output_painted"], fp),
        "H_out": ratio(s["output_holes"], fp),
        "available": fp - s["suppressed_footprint"],
        "footprint": fp,
        "availability": ratio(fp - s["suppressed_footprint"], fp),
        "on_air_footprint": s["on_air_footprint"],
        "R": ratio(s["reflection_as_occluder"], s["reflection"]),
    }


def merge(sums):
    total = {}
    for s in sums:
        for k, v in s.items():
            if isinstance(v, dict):
                d = total.setdefault(k, {})
                for kk, vv in v.items():
                    d[kk] = d.get(kk, 0) + vv
            else:
                total[k] = total.get(k, 0) + v
    return total


def close(a, b, rel=1e-9):
    return a == b or abs(a - b) <= rel * max(abs(a), abs(b), 1e-300)


def cross_check(out, row, sweep, rev3):
    """Sweep sums at the bound preset vs the eval matte CLI on the same row."""
    ev = load(Path(out) / "eval" / f"{row}.json")
    clip = ev["clips"][0]["result"]
    t = next(x for x in sweep["tuples"] if x["tuple"] == rev3)
    s = t["sums"]
    m = metrics(s)
    problems = []
    exact = [
        ("frames", s["frames"], clip["frames"]),
        ("footprint_px", s["footprint"], clip["footprint_px"]),
        ("unplated_footprint_px", s["unplated_footprint_px"], clip["unplated_footprint_px"]),
        ("pure_occluder_px", s["pure_occluder"], clip["pure_occluder_px"]),
        ("pure_occluder_px_painted_hard", s["pure_occluder_painted"], clip["pure_occluder_px_painted_hard"]),
        ("pure_field_px", s["pure_field"], clip["pure_field_px"]),
        ("pure_field_px_holes_hard", s["pure_field_holes"], clip["pure_field_px_holes_hard"]),
        ("suppressed_frames", s["suppressed_frames"], clip["output"]["suppressed_frames"]),
        ("suppressed_footprint_px", s["suppressed_footprint"], clip["output"]["suppressed_footprint_px"]),
        ("on_air_footprint_px", s["on_air_footprint"], clip["output"]["on_air"]["footprint_px"]),
        ("stats_mismatches", t["stats_mismatches"], 0),
    ]
    for name, a, b in exact:
        if a != b:
            problems.append(f"{name}: sweep {a} cli {b}")
    near = [
        ("occluder_px", s["occluder"], clip["occluder_px"]),
        ("occluder_painted", m["P_raw"], clip["occluder_painted"]),
        ("field_holes", m["H_raw"], clip["field_holes"]),
        ("output.occluder_painted", m["P_out"], clip["output"]["occluder_painted"]),
        ("output.field_holes", m["H_out"], clip["output"]["field_holes"]),
        ("on_air.occluder_painted", m["P_on"], clip["output"]["on_air"]["occluder_painted"]),
        ("on_air.field_holes", m["H_on"], clip["output"]["on_air"]["field_holes"]),
    ]
    for name, a, b in near:
        if not close(a, b):
            problems.append(f"{name}: sweep {a!r} cli {b!r}")
    return problems


def preset_tuple(root, court):
    import tomllib
    with open(Path(root) / "data" / "keyer" / f"syn-bb-{court}.toml", "rb") as f:
        d = tomllib.load(f)["difference"]
    return {"mode": {"difference": "Difference", "min": "Min"}[d["mode"]],
            "d_lo": float(d["d_lo"]), "d_hi": float(d["d_hi"]), "w_c": float(d["w_c"])}


def objective_key(t, repair):
    """Rank of an eligible tuple, lower first.

    D-061 (g): worst-row max(P_on/0.005, H_on/0.02), a row with no on-air
    footprint scoring +inf, then aggregate R, higher minimum group availability,
    stable order. One row held on every frame scores +inf at every tuple, so
    every tuple ties and the tie-break picks (R25, nfhs-A-r0).

    D-066 (d): first the number of support-eligible rows with no on-air
    footprint (fewer wins), then the worst row over the rows that have one, then
    D-061's tie-breaks. A row held at every tuple adds the same count to each
    and drops out of the ranking (it still counts in its group's availability,
    D-061 (f)); a tuple that holds a row the others keep on air ranks after them.
    """
    if repair is None:
        return (t["worst_row"], t["aggregate_R"], -t["min_group_availability"], t["index"])
    return (len(t["zero_on_air_rows"]), t["worst_row_on_air"], t["aggregate_R"],
            -t["min_group_availability"], t["index"])


def court_groups(court, eligible_rows, protocol, repair):
    """Declared groups of a court and their support-eligible rows."""
    names = list(protocol["end_order"])
    if repair is not None:
        names += [g for g in REPAIR_SUBS if g in repair["groups"].get(court, [])]
    return {g: [r for r in eligible_rows if group_of(r) == g] for g in names}


def select(out, protocol, repair=None):
    root = Path(__file__).resolve().parent.parent
    elig = load(Path(out) / "eligibility.json")
    report = {"rule": "D-061" if repair is None else "D-061 as amended by D-066",
              "courts": {}, "cross_check": {}, "stopped": None}
    sweeps = {}
    for row, e in elig.items():
        if e["eligible"]:
            path = Path(out) / "sweep" / f"{row}.json"
            if not path.exists():
                report["stopped"] = f"sweep result missing for eligible row {row}"
                atomic(Path(out) / "selection.json", report)
                print(report["stopped"])
                return 2
            sweeps[row] = load(path)
            if sweeps[row]["integrity"] != 0:
                report["stopped"] = f"integrity {sweeps[row]['integrity']} on {row}"
    # (e) cross-check before any selection.
    mismatched = False
    for row, sw in sweeps.items():
        court = row.split("-")[0]
        problems = cross_check(out, row, sw, preset_tuple(root, court))
        report["cross_check"][row] = problems or "match"
        mismatched |= bool(problems)
    if mismatched:
        report["stopped"] = "sweep differs from eval matte at the bound preset (D-061 (e))"
    if report["stopped"]:
        atomic(Path(out) / "selection.json", report)
        print("STOP:", report["stopped"])
        return 2
    tuples = None
    for court in protocol["court_order"]:
        court_rows = [r for r in elig if r.startswith(court + "-")]
        if repair is None:
            court_rows = [r for r in court_rows if not is_repair_row(r)]
        eligible_rows = [r for r in court_rows if elig[r]["eligible"]]
        groups = court_groups(court, eligible_rows, protocol, repair)
        entry = {
            "rows": len(court_rows),
            "support_eligible_rows": eligible_rows,
            "ineligible": {r: elig[r]["reasons"] for r in court_rows if not elig[r]["eligible"]},
            "groups": {k: v for k, v in groups.items()},
        }
        report["courts"][court] = entry
        if not eligible_rows:
            entry["selected"] = None
            entry["reason"] = "no support-eligible rows"
            continue
        n = len(sweeps[eligible_rows[0]]["tuples"])
        tuples = [sweeps[eligible_rows[0]]["tuples"][i]["tuple"] for i in range(n)]
        table = []
        for i, tup in enumerate(tuples):
            per_row = {}
            for r in eligible_rows:
                assert sweeps[r]["tuples"][i]["tuple"] == tup
                per_row[r] = metrics(sweeps[r]["tuples"][i]["sums"])
            per_group = {}
            for end, rs in groups.items():
                if rs:
                    per_group[end] = metrics(merge(sweeps[r]["tuples"][i]["sums"] for r in rs))
            all_rows = metrics(merge(sweeps[r]["tuples"][i]["sums"] for r in eligible_rows))
            coverage = all(groups.values())
            fails = []
            if not coverage:
                fails.append("a first-use group has no support-eligible row" if repair is None
                             else "a declared group has no support-eligible row")
            for end, g in per_group.items():
                for key, lim in (("P_raw", P_MAX), ("H_raw", H_MAX), ("P_on", P_MAX), ("H_on", H_MAX)):
                    if g[key] > lim:
                        fails.append(f"{end} {key} {g[key]:.6f} > {lim}")
                if g["availability"] < AVAIL_MIN:
                    fails.append(f"{end} availability {g['availability']:.4f} < {AVAIL_MIN}")
            worst = max(
                (math.inf if m["on_air_footprint"] == 0 else max(m["P_on"] / P_MAX, m["H_on"] / H_MAX))
                for m in per_row.values())
            on_air = [max(m["P_on"] / P_MAX, m["H_on"] / H_MAX)
                      for m in per_row.values() if m["on_air_footprint"] > 0]
            violation = max(
                max(g["P_raw"] / P_MAX, g["H_raw"] / H_MAX, g["P_on"] / P_MAX, g["H_on"] / H_MAX,
                    (AVAIL_MIN / g["availability"]) if g["availability"] > 0 else math.inf)
                for g in per_group.values()) if per_group else math.inf
            table.append({
                "index": i, "tuple": tup, "eligible": not fails, "fails": fails,
                "worst_row": worst, "aggregate_R": all_rows["R"],
                "zero_on_air_rows": sorted(r for r, m in per_row.items() if m["on_air_footprint"] == 0),
                "worst_row_on_air": max(on_air) if on_air else math.inf,
                "min_group_availability": min(g["availability"] for g in per_group.values()),
                "violation": violation,
                "groups": per_group, "rows": per_row,
            })
        entry["table"] = table
        if court not in GATED:
            entry["selected"] = None
            entry["reason"] = "reported only (D-061 (h)); preset stays revision 3"
            continue
        ok = [t for t in table if t["eligible"]]
        if not ok:
            best = min(table, key=lambda t: (t["violation"], t["index"]))
            entry["selected"] = None
            entry["reason"] = "no eligible tuple (D-061 (i))"
            entry["smallest_violation"] = {k: best[k] for k in ("tuple", "violation", "fails")}
            continue
        best = min(ok, key=lambda t: objective_key(t, repair))
        entry["selected"] = best["tuple"]
        entry["selected_summary"] = {k: best[k] for k in (
            "worst_row", "worst_row_on_air", "zero_on_air_rows", "aggregate_R",
            "min_group_availability", "groups")}
        entry["eligible_tuples"] = len(ok)
    gated_ok = all(report["courts"].get(c, {}).get("selected") for c in GATED)
    report["outcome"] = "candidates selected" if gated_ok else "stopped: no eligible tuple for a gated court (D-061 (i))"
    atomic(Path(out) / "selection.json", report)
    for court, entry in report["courts"].items():
        print(court, entry.get("selected"), entry.get("reason", ""), entry.get("eligible_tuples", ""))
    print(report["outcome"])
    return 0 if gated_ok else 1


def main():
    cmd, out, protocol = sys.argv[1], sys.argv[2], load(sys.argv[3])
    repair = load(sys.argv[4]) if len(sys.argv) > 4 else None
    if repair is not None and repair.get("format") != "notele-m2-15-repair-protocol":
        sys.exit("not a repair protocol: " + sys.argv[4])
    if cmd == "eligibility":
        eligibility(out, protocol, repair)
    elif cmd == "manifest":
        manifest(out, protocol)
    elif cmd == "select":
        sys.exit(select(out, protocol, repair))
    else:
        sys.exit(64)


if __name__ == "__main__":
    main()
