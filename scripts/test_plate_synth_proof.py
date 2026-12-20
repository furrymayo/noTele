#!/usr/bin/env python3
"""Fast standard-library tests of proof file helpers, not image evidence."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import shlex
import subprocess
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

SPEC = importlib.util.spec_from_file_location(
    "plate_proof", Path(__file__).with_name("plate-synth-proof.py"))
if SPEC is None or SPEC.loader is None:
    raise RuntimeError("cannot load plate proof helper")
PROOF = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROOF)


class ProofFiles(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="notele-plate-proof-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_output_must_be_outside_repo_and_input_suite_trees(self):
        repo = self.root / "repo"
        PROOF.check_output(self.root / "scratch", repo)
        with self.assertRaises(ValueError):
            PROOF.check_output(repo / "output", repo)
        suite = self.root / "suite"
        suite.mkdir()
        (suite / "MANIFEST.json").write_text("{}")
        with self.assertRaises(ValueError):
            PROOF.check_output(suite / "new/output", repo)

    def test_guard_refusal_never_runs_tools_inside_shell_conditionals(self):
        # These are refusal probes, not synthetic image/evaluation evidence.
        guard = self.root / "guard.sh"
        guard.write_text("#!/bin/bash\nexit 75\n")
        guard.chmod(0o755)
        marker = self.root / "tool-was-invoked"
        tool = self.root / "tool.sh"
        tool.write_text("#!/bin/bash\nprintf invoked > " + shlex.quote(str(marker)) + "\n")
        tool.chmod(0o755)
        env = dict(os.environ, NOTELE_QUIET_GUARD=str(guard),
                   NOTELE_TOOLS=str(tool), NOTELE_CALIB_PRESET="bb-ncaa")
        env.pop("NOTELE_CALIB_SHOT", None)
        scripts = Path(__file__).resolve().parent
        for name, stage in (("plate-synth-proof.sh", ["eval", "wide", "0.6"]),
                            ("calib-synth-proof.sh", ["all"])):
            with self.subTest(script=name):
                result = subprocess.run(["bash", str(scripts / name),
                                         str(self.root / name), *stage],
                                        env=env, stdout=subprocess.PIPE,
                                        stderr=subprocess.STDOUT, text=True)
                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertFalse(marker.exists(), result.stdout)

    def test_space_guard_keeps_forty_gib_free(self):
        limit = 40 * 1024 ** 3
        with mock.patch.object(PROOF.os, "statvfs", return_value=SimpleNamespace(f_bavail=limit, f_frsize=1)):
            PROOF.check_space(self.root)
        with mock.patch.object(PROOF.os, "statvfs", return_value=SimpleNamespace(f_bavail=limit - 1, f_frsize=1)):
            with self.assertRaises(ValueError):
                PROOF.check_space(self.root)

    def test_binding_hashes_exact_bytes_and_refuses_a_different_rebinding(self):
        venue, preset = self.root / "venue/court.toml", self.root / "preset.toml"
        venue.parent.mkdir()
        original = 'format = "notele-venue"\nschema_version = 1\nrevision = 1\n'
        venue.write_text(original, encoding="utf-8")
        preset.write_bytes(b"exact preset bytes\n")
        PROOF.bind(venue, preset)
        first = venue.read_text(encoding="utf-8")
        self.assertIn("schema_version = 2", first)
        self.assertIn(hashlib.sha256(preset.read_bytes()).hexdigest(), first)
        relative = os.path.relpath(preset, venue.parent).replace(os.sep, "/")
        self.assertIn(json.dumps(relative), first)
        PROOF.bind(venue, preset)
        self.assertEqual(venue.read_text(encoding="utf-8"), first)
        preset.write_bytes(b"changed\n")
        with self.assertRaises(ValueError):
            PROOF.bind(venue, preset)
        self.assertEqual(venue.read_text(encoding="utf-8"), first)
        self.assertEqual(sorted(p.name for p in venue.parent.iterdir()), ["court.toml"])

    def test_binding_case_preserves_nested_calibration_lens_files(self):
        # File-copy fixture only, not a calibrated lens or image result.
        output = self.root / "proof"
        source = output / "calibration/bb-ncaa-s7/venue"
        lens = source / "lenses/lens1.toml"
        lens.parent.mkdir(parents=True)
        lens.write_bytes(b"synthetic lens file-copy fixture\n")
        digest = hashlib.sha256(lens.read_bytes()).hexdigest()
        original = ('format = "notele-venue"\nschema_version = 1\nrevision = 1\n'
                    '\n[[lens]]\nid = "lens1"\nfile = "lenses/lens1.toml"\n'
                    'sha256 = "' + digest + '"\n')
        (source / "court.toml").write_text(original, encoding="utf-8")
        script = Path(__file__).with_name("plate-synth-proof.sh")
        result = subprocess.run(["bash", str(script), str(output), "bind"],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.assertEqual(result.returncode, 0, result.stdout)
        for case in ("wide-g60", "wide-g100", "medium-g60", "medium-g100"):
            copied = output / "venues" / case
            self.assertEqual((copied / "lenses/lens1.toml").read_bytes(), lens.read_bytes())
            text = (copied / "court.toml").read_text(encoding="utf-8")
            self.assertIn('file = "lenses/lens1.toml"', text)
            self.assertIn(digest, text)
        self.assertEqual((source / "court.toml").read_text(encoding="utf-8"), original)

    def test_graphics_selection_keeps_original_expressions_and_image_headers(self):
        source = Path(__file__).resolve().parent.parent / "data/graphics/bb-test.toml"
        target = self.root / "medium.toml"
        PROOF.graphics(source, target, "1002")
        text = target.read_text(encoding="utf-8")
        self.assertNotIn("id = 1001", text)
        self.assertIn("id = 1002", text)
        self.assertIn('x = "logo_box_2_x_min"', text)
        self.assertIn('id = "test-2"', text)
        with self.assertRaises(ValueError):
            PROOF.graphics(source, target, "9999")
        self.assertEqual(target.read_text(encoding="utf-8"), text)

    def test_truth_comparison_rejects_geometry_changes_and_missing_frames(self):
        directories = [self.root / name for name in ("empty", "played", "reference")]
        # Deliberately tiny JSON equality fixtures; no projected image is claimed.
        row = {"frame": 0, "mount": {"value": 1}, "ptz": {"value": 2},
               "distortion": {"value": 3}, "centre": {"value": 4}}
        for directory in directories:
            directory.mkdir()
            (directory / "clip.json").write_text(json.dumps({"optics": {"x": 1}, "field": {"x": 2}}))
            (directory / "truth.jsonl").write_text(json.dumps(row) + "\n")
        with contextlib.redirect_stdout(io.StringIO()):
            PROOF.views(*directories)
        changed = dict(row, ptz={"value": 5})
        (directories[1] / "truth.jsonl").write_text(json.dumps(changed) + "\n")
        with self.assertRaises(ValueError):
            PROOF.views(*directories)
        (directories[1] / "truth.jsonl").write_text("")
        with self.assertRaises(ValueError):
            PROOF.views(*directories)

    def test_table_judges_ph_but_reports_reflection_ungated(self):
        # Policy-only JSON fixtures, NOT measured synthetic image evidence.
        target = self.root / "policy-result.json"
        for p, h, expected in ((0.004, 0.01, 0), (0.006, 0.01, 1), (0.004, 0.03, 1)):
            data = {"plate_draw_view": "venue-fixed", "integrity": {}, "clips": [],
                    "total": {"occluder_px": 1, "frames": 1, "footprint_px": 100,
                              "occluder_painted": p, "field_holes": h,
                              "field_holes_incl_reflections": 0.4,
                              "output": {"occluder_painted": p, "field_holes": h,
                                         "ordinary_floor_fraction": 0.5, "suppressed_frames": 0,
                                         "available_footprint_fraction": 1.0},
                              "reflection": {"as_occluder_of_reflection": 0.99}}}
            target.write_text(json.dumps(data))
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                self.assertEqual(PROOF.table([target]), expected)
            self.assertIn("reported (ungated, provisional, D-050)", output.getvalue())

    def test_table_cannot_promote_suppressed_output_from_raw_key_pass(self):
        target = self.root / "suppressed-policy-result.json"
        data = {"plate_draw_view": "venue-fixed", "integrity": {}, "clips": [],
                "total": {"occluder_px": 1, "frames": 2, "footprint_px": 100,
                          "occluder_painted": 0.0, "field_holes": 0.0,
                          "field_holes_incl_reflections": 0.4,
                          "reflection": {"as_occluder_of_reflection": 0.99},
                          "output": {"occluder_painted": 0.0, "field_holes": 0.25,
                                     "ordinary_floor_fraction": 0.5,
                                     "suppressed_frames": 1, "available_footprint_fraction": 0.5}}}
        target.write_text(json.dumps(data))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(PROOF.table([target]), 1)
        data["total"]["output"]["field_holes"] = 0.0
        data["total"]["output"]["ordinary_floor_fraction"] = 0.01
        target.write_text(json.dumps(data))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(PROOF.table([target]), 1)

    def test_table_refuses_truth_draws_integrity_failures_and_no_crossing(self):
        target = self.root / "result.json"
        for data in (
            {"plate_draw_view": "truth", "integrity": {}},
            {"plate_draw_view": "venue-fixed", "integrity": {"plate_invalid": 1}},
            {"plate_draw_view": "venue-fixed", "integrity": {}, "total": {"occluder_px": 0}},
        ):
            target.write_text(json.dumps(data))
            with contextlib.redirect_stdout(io.StringIO()), self.assertRaises(ValueError):
                PROOF.table([target])


if __name__ == "__main__":
    unittest.main()
