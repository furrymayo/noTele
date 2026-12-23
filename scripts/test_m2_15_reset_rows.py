#!/usr/bin/env python3
"""The D-061 row driver parses and lists its 36 rows under the host's bash.

macOS /bin/bash 3.2 rejected the first driver at run time ("bad substitution")
even though `bash -n` passed, so this runs the real script, not a syntax check.
"""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "m2-15-reset-rows.sh"
PROTOCOL = ROOT / "data" / "keyer" / "m2-15-reset-protocol.json"


def shells():
    found = []
    for candidate in ("/bin/bash", shutil.which("bash")):
        if candidate and Path(candidate).exists() and candidate not in found:
            found.append(candidate)
    return found


class ResetRows(unittest.TestCase):
    def list_rows(self, shell, split):
        with tempfile.TemporaryDirectory(prefix="notele-reset-rows-") as tmp:
            out = Path(tmp) / "out"
            done = subprocess.run([shell, str(SCRIPT), str(out), split, "list"],
                                  capture_output=True, text=True, check=False)
            self.assertFalse(out.exists(), "list must not create the output tree")
        return done

    def test_tuning_list_is_the_protocol_table_under_every_bash(self):
        protocol = json.loads(PROTOCOL.read_text())
        self.assertTrue(shells())
        for shell in shells():
            with self.subTest(shell=shell):
                done = self.list_rows(shell, "tuning")
                self.assertEqual(done.returncode, 0, done.stderr)
                rows = [line.split() for line in done.stdout.splitlines()]
                self.assertEqual(len(rows), 36)
                expected = []
                for ci, court in enumerate(protocol["court_order"]):
                    for ei, end in enumerate(protocol["end_order"]):
                        for ri, recipe in enumerate(protocol["recipes"]):
                            expected.append((f"{court}-{end}-r{ri}", court, end,
                                             str(61001 + 1000 * ci + 100 * ei + ri),
                                             str(protocol["graphic_by_end"][end]),
                                             str(recipe["gloss"]), str(recipe["players"]),
                                             recipe["lighting"]))
                got = [(r[0], r[1], r[2], r[3], r[7], r[8], r[9], r[10]) for r in rows]
                self.assertEqual(got, expected)
                for row in rows:
                    lane, aim = row[4], row[6]
                    self.assertEqual(aim, lane if row[2] == "A" else lane.lstrip("-"))

    def test_holdout_list_still_refuses_before_freeze(self):
        for shell in shells():
            with self.subTest(shell=shell):
                done = self.list_rows(shell, "holdout")
                self.assertEqual(done.returncode, 65)
                self.assertIn("hold-out refused", done.stderr)

    def test_every_row_render_has_players_follow_the_aim(self):
        # D-062: both twins of every row move the players with --aim.
        text = SCRIPT.read_text()
        calls = [c for c in text.split('run "$BIN" synth')[1:]]
        self.assertEqual(len(calls), 2)
        for call in calls:
            command = call.split("--out", 1)[0]
            self.assertIn("--aim", command)
            self.assertIn("--occluders-follow-aim", command)


if __name__ == "__main__":
    unittest.main()
