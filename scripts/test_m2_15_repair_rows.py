#!/usr/bin/env python3
"""The D-066 repair row driver lists its 30 rows under the host's bash, and its
row checker accepts a complete clip/twin and names what is wrong otherwise.

macOS /bin/bash 3.2 rejected the first D-061 driver at run time ("bad
substitution") even though `bash -n` passed, so this runs the real script.
"""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "m2-15-repair-rows.sh"
CHECK = ROOT / "scripts" / "m2-15-repair-rows-check.py"
REPAIR = ROOT / "data" / "keyer" / "m2-15-repair-protocol.json"


def shells():
    found = []
    for candidate in ("/bin/bash", shutil.which("bash")):
        if candidate and Path(candidate).exists() and candidate not in found:
            found.append(candidate)
    return found


def fake_clip(path, seed, empty):
    path.mkdir(parents=True)
    for name in ("clip.mov", "truth.jsonl"):
        (path / name).write_text("")
    for name in ("matte", "reflection"):
        (path / name).mkdir()
    clip = {"format": "notele-synth", "seed": seed, "frames": 45,
            "empty_floor": True if empty else None}
    (path / "clip.json").write_text(json.dumps(clip))


class RepairRows(unittest.TestCase):
    def test_list_is_the_protocol_table_under_every_bash(self):
        rows = json.loads(REPAIR.read_text())["rows"]
        expected = [(r["id"], r["clip"], r["clip"].rsplit("-s", 1)[1], str(r["gloss"]))
                    for r in rows]
        self.assertEqual(len(expected), 30)
        self.assertTrue(shells())
        for shell in shells():
            with self.subTest(shell=shell):
                with tempfile.TemporaryDirectory(prefix="notele-repair-rows-") as tmp:
                    out = Path(tmp) / "out"
                    done = subprocess.run([shell, str(SCRIPT), str(out), "list"],
                                          capture_output=True, text=True, check=False)
                    self.assertFalse(out.exists(), "list must not create the output tree")
                self.assertEqual(done.returncode, 0, done.stderr)
                got = [tuple(line.split()) for line in done.stdout.splitlines()]
                self.assertEqual(got, expected)

    def test_unknown_stage_is_refused(self):
        done = subprocess.run(["bash", str(SCRIPT), "/nonexistent/out", "select"],
                              capture_output=True, text=True, check=False)
        self.assertEqual(done.returncode, 64)

    def test_all_never_runs_selection(self):
        # D-066 (f) / rayleigh: row support statuses are reported before any
        # selection, so the driver stops at the sweep.
        text = SCRIPT.read_text()
        self.assertNotIn('"$SELECT" select', text)
        self.assertIn('"$SELECT" eligibility "$OUT" "$RESET" "$REPAIR"', text)

    def test_rows_are_drawn_with_the_truth_camera_from_plates(self):
        text = SCRIPT.read_text()
        self.assertIn("plate capture --truth", text)
        self.assertIn('eval matte "$OUT/played/$id" --plates "$OUT/plates"', text)
        self.assertNotIn("--venue", text)
        self.assertNotIn("calib-synth-proof.sh", text)

    def check(self, kind, path, seed):
        return subprocess.run([sys.executable, str(CHECK), kind, str(path), str(seed)],
                              capture_output=True, text=True, check=False)

    def test_check_accepts_a_complete_clip_and_twin(self):
        with tempfile.TemporaryDirectory() as tmp:
            played = Path(tmp) / "SYN-BB-GLOSS" / "bb-ncaa-static-g60-s646001"
            twin = Path(tmp) / "twins" / "bb-ncaa-static-g60-s646001"
            fake_clip(played, 646001, empty=False)
            fake_clip(twin, 646001, empty=True)
            self.assertEqual(self.check("clip", played, 646001).returncode, 0)
            self.assertEqual(self.check("twin", twin, 646001).returncode, 0)
            # Swapped roles fail.
            self.assertEqual(self.check("clip", twin, 646001).returncode, 1)
            self.assertEqual(self.check("twin", played, 646001).returncode, 1)

    def test_check_names_a_wrong_seed_and_missing_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            played = Path(tmp) / "bb-ncaa-static-g60-s646001"
            fake_clip(played, 646002, empty=False)
            done = self.check("clip", played, 646001)
            self.assertEqual(done.returncode, 1)
            self.assertIn("seed 646002 != 646001", done.stdout)
            (played / "clip.mov").unlink()
            done = self.check("clip", played, 646001)
            self.assertEqual(done.returncode, 1)
            self.assertIn("missing clip.mov", done.stdout)


if __name__ == "__main__":
    unittest.main()
