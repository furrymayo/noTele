#!/usr/bin/env python3
"""D-066 tests for scripts/m2-15-reset-select.py (stdlib unittest).

Synthetic OUT directories: hand-made sweep sums, eval results derived from the
same sums (so the D-061 (e) cross-check matches), probe and status files. The
repository's revision-3 presets bind the cross-check tuples.

Run: python3 scripts/test_m2_15_repair_select.py
"""
import contextlib
import importlib.util
import io
import json
import math
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("sel", ROOT / "scripts" / "m2-15-reset-select.py")
assert SPEC is not None and SPEC.loader is not None
sel = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sel)
PROTOCOL = sel.load(ROOT / "data" / "keyer" / "m2-15-reset-protocol.json")
REPAIR = sel.load(ROOT / "data" / "keyer" / "m2-15-repair-protocol.json")

T_NCAA = {"mode": "Difference", "d_lo": 32.0, "d_hi": 64.0, "w_c": 0.5}   # NCAA rev3
T_NFHS = {"mode": "Difference", "d_lo": 64.0, "d_hi": 128.0, "w_c": 2.0}  # NFHS rev3
T_NEW = {"mode": "Difference", "d_lo": 64.0, "d_hi": 128.0, "w_c": 1.0}
TUPLES = [T_NCAA, T_NFHS, T_NEW]


def sums(p, h, r=0.05, on=1.0, fp=100_000):
    on_fp = int(round(fp * on))
    painted, holes = int(round(p * on_fp)), int(round(h * on_fp))
    return {
        "frames": 48, "footprint": fp, "unplated_footprint_px": 0,
        "painted": painted, "holes": holes,
        "on_air_footprint": on_fp, "on_air_painted": painted, "on_air_holes": holes,
        "output_painted": painted, "output_holes": holes,
        "suppressed_footprint": fp - on_fp, "suppressed_frames": 0 if on_fp else 48,
        "reflection": 10_000, "reflection_as_occluder": int(round(r * 10_000)),
        "occluder": 5_000, "pure_occluder": 5_000, "pure_occluder_painted": 0,
        "pure_field": fp - 5_000, "pure_field_holes": 0,
    }


def eval_result(s):
    m = sel.metrics(s)
    return {"clips": [{"result": {
        "frames": s["frames"], "footprint_px": s["footprint"],
        "unplated_footprint_px": s["unplated_footprint_px"],
        "pure_occluder_px": s["pure_occluder"],
        "pure_occluder_px_painted_hard": s["pure_occluder_painted"],
        "pure_field_px": s["pure_field"], "pure_field_px_holes_hard": s["pure_field_holes"],
        "occluder_px": s["occluder"], "occluder_painted": m["P_raw"], "field_holes": m["H_raw"],
        "output": {
            "suppressed_frames": s["suppressed_frames"],
            "suppressed_footprint_px": s["suppressed_footprint"],
            "occluder_painted": m["P_out"], "field_holes": m["H_out"],
            "on_air": {"footprint_px": s["on_air_footprint"],
                       "occluder_painted": m["P_on"], "field_holes": m["H_on"]},
        },
    }}]}


# Per row: sums at T_NCAA, T_NFHS, T_NEW.
ROWS = {
    # NCAA first-use rows: D-061 alone prefers T_NCAA.
    "ncaa-A-r1": [sums(.001, .002, .05), sums(.002, .003, .10), sums(.003, .004, .20)],
    "ncaa-B-r1": [sums(.001, .002, .05), sums(.002, .003, .10), sums(.003, .004, .20)],
    # NCAA regression-shaped rows: the gloss g60 shape fails P except at T_NEW.
    "ncaa-gloss-646001": [sums(.009, .002), sums(.008, .002), sums(.004, .005)],
    "ncaa-occl-640000": [sums(.001, .002)] * 3,
    # NFHS: A-r0 is held on every frame at every tuple (R25's nfhs-A-r0).
    "nfhs-A-r2": [sums(.001, .015, .05, fp=1_000_000), sums(.002, .004, .02, fp=1_000_000),
                  sums(.001, .003, .10, fp=1_000_000)],
    "nfhs-A-r0": [sums(0, 0, .05, on=0.0, fp=20_000)] * 3,
    "nfhs-B-r3": [sums(.001, .002, .05)] * 3,
    "nfhs-gloss-648000": [sums(.001, .002)] * 3,
    "nfhs-occl-641000": [sums(.001, .002)] * 3,
}


def make_out(tmp, drop_support=()):
    out = Path(tmp)
    for d in ("status", "probe", "sweep", "eval"):
        (out / d).mkdir()
    for row, per_tuple in ROWS.items():
        court = row.split("-")[0]
        if sel.is_repair_row(row):
            st = {"render": "ok", "capture": "ok"}
        else:
            st = {"calibration": "ok", "render": "ok", "views": "ok", "capture": "ok",
                  "shot": "medium-" + row.split("-")[1].lower()}
        sel.atomic(out / "status" / f"{row}.json", st)
        sel.atomic(out / "probe" / f"{row}.json", {
            "footprint_px": per_tuple[0]["footprint"], "ordinary_floor_fraction": 0.5,
            "player_fraction": 0.0 if row in drop_support else 0.05,
            "player_weight": 0.0 if row in drop_support else 5000.0,
            "reflection_weight": 5000.0})
        sel.atomic(out / "sweep" / f"{row}.json", {"integrity": 0, "tuples": [
            {"tuple": t, "sums": s, "stats_mismatches": 0} for t, s in zip(TUPLES, per_tuple)]})
        bound = {"ncaa": T_NCAA, "nfhs": T_NFHS}[court]
        sel.atomic(out / "eval" / f"{row}.json", eval_result(per_tuple[TUPLES.index(bound)]))
    return out


def run(out, repair):
    with contextlib.redirect_stdout(io.StringIO()):
        sel.eligibility(out, PROTOCOL, repair)
        rc = sel.select(out, PROTOCOL, repair)
    return rc, sel.load(Path(out) / "selection.json")


class RepairSelection(unittest.TestCase):
    def test_d061_lets_a_held_row_turn_the_objective_into_the_tie_break(self):
        """RED for D-066 (d): the R25 defect, reproduced on D-061's key."""
        with tempfile.TemporaryDirectory() as tmp:
            rc, rep = run(make_out(tmp), None)
        self.assertEqual(rc, 0)
        nfhs = rep["courts"]["nfhs"]
        self.assertTrue(all(math.isinf(t["worst_row"]) for t in nfhs["table"]))
        # Lowest aggregate R wins the tie, although T_NEW's worst on-air row is better.
        self.assertEqual(nfhs["selected"], T_NFHS)
        self.assertEqual(rep["courts"]["ncaa"]["selected"], T_NCAA)
        # Without the repair protocol the regression-shaped rows are not in the basis.
        ncaa = rep["courts"]["ncaa"]
        self.assertEqual(ncaa["rows"], 2)
        self.assertNotIn("ncaa-gloss-646001", ncaa["support_eligible_rows"])
        self.assertEqual(set(ncaa["groups"]), {"A", "B"})

    def test_d066_ranks_on_air_rows_and_keeps_the_held_row_in_availability(self):
        with tempfile.TemporaryDirectory() as tmp:
            rc, rep = run(make_out(tmp), REPAIR)
        self.assertEqual(rc, 0)
        self.assertEqual(rep["rule"], "D-061 as amended by D-066")
        nfhs = rep["courts"]["nfhs"]
        self.assertEqual(nfhs["selected"], T_NEW)
        s = nfhs["selected_summary"]
        self.assertEqual(s["zero_on_air_rows"], ["nfhs-A-r0"])
        self.assertAlmostEqual(s["worst_row_on_air"], 0.2)
        # A-r0's held footprint still counts in group A's availability (D-061 (f)).
        self.assertAlmostEqual(s["groups"]["A"]["availability"], 1_000_000 / 1_020_000)
        self.assertEqual(set(nfhs["groups"]), {"A", "B", "occl", "gloss"})

    def test_d066_regression_shaped_groups_bind_the_selection(self):
        with tempfile.TemporaryDirectory() as tmp:
            rc, rep = run(make_out(tmp), REPAIR)
        ncaa = rep["courts"]["ncaa"]
        self.assertEqual(ncaa["selected"], T_NEW)
        self.assertEqual(ncaa["eligible_tuples"], 1)
        fails = {i: t["fails"] for i, t in enumerate(ncaa["table"])}
        self.assertTrue(any("gloss P_on" in f for f in fails[0]), fails[0])
        self.assertTrue(any("gloss P_on" in f for f in fails[1]), fails[1])
        self.assertEqual(fails[2], [])
        self.assertTrue(all(v == "match" for v in rep["cross_check"].values()), rep["cross_check"])

    def test_d066_declared_group_without_an_eligible_row_stops(self):
        with tempfile.TemporaryDirectory() as tmp:
            rc, rep = run(make_out(tmp, drop_support=("nfhs-gloss-648000",)), REPAIR)
        self.assertEqual(rc, 1)
        nfhs = rep["courts"]["nfhs"]
        self.assertIsNone(nfhs["selected"])
        self.assertIn("nfhs-gloss-648000", nfhs["ineligible"])
        self.assertTrue(all("a declared group has no support-eligible row" in t["fails"]
                            for t in nfhs["table"]))
        self.assertTrue(rep["outcome"].startswith("stopped"))

    def test_objective_puts_a_tuple_that_holds_an_extra_row_last(self):
        base = {"aggregate_R": 0.1, "min_group_availability": 0.95}
        keeps = dict(base, index=0, zero_on_air_rows=["a"], worst_row_on_air=0.9, worst_row=math.inf)
        holds = dict(base, index=1, zero_on_air_rows=["a", "b"], worst_row_on_air=0.1,
                     worst_row=math.inf)
        holds["aggregate_R"] = 0.0
        self.assertEqual(min([keeps, holds], key=lambda t: sel.objective_key(t, REPAIR)), keeps)
        # D-061 ties both at +inf and lets aggregate R pick the tuple that holds more.
        self.assertEqual(min([keeps, holds], key=lambda t: sel.objective_key(t, None)), holds)

    def test_row_ids_and_groups(self):
        self.assertTrue(sel.is_repair_row("ncaa-gloss-646001"))
        self.assertTrue(sel.is_repair_row("nba-occl-643000"))
        self.assertFalse(sel.is_repair_row("ncaa-A-r1"))
        self.assertEqual(sel.group_of("nfhs-B-r3"), "B")
        self.assertEqual(sel.group_of("nfhs-occl-641000"), "occl")
        g = sel.court_groups("nba", ["nba-A-r0", "nba-occl-643000"], PROTOCOL, REPAIR)
        self.assertEqual(g, {"A": ["nba-A-r0"], "B": [], "occl": ["nba-occl-643000"]})
        self.assertEqual(set(sel.court_groups("nba", [], PROTOCOL, None)), {"A", "B"})

    def test_repair_protocol_is_consistent(self):
        self.assertEqual(REPAIR["format"], "notele-m2-15-repair-protocol")
        ids = [r["id"] for r in REPAIR["rows"]]
        self.assertEqual(len(ids), 30)
        self.assertEqual(len(set(ids)), 30)
        for r in REPAIR["rows"]:
            court, group, seed = r["id"].split("-")
            self.assertIn(group, REPAIR["groups"][court])
            self.assertTrue(r["clip"].endswith(f"-s{seed}"))
            self.assertTrue(640_000 <= int(seed) < 650_000)
        # Held-out seeds untouched, D-061 thresholds unchanged.
        self.assertEqual(PROTOCOL["split_seed_bases"]["holdout"], 71001)
        self.assertEqual((sel.P_MAX, sel.H_MAX, sel.AVAIL_MIN), (0.005, 0.02, 0.90))


if __name__ == "__main__":
    unittest.main()
