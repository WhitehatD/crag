#!/usr/bin/env python3
"""The device tests find what they are there to find: tried on something that passes for crag, first
with nothing wrong with it and then with one fault at a time (`fake_crag.py`), and on ledgers that
were damaged on purpose.

    python3 tests/devices/test_run.py

Linux or macOS, with cargo to build the probe. Python's own library only.
"""

import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import run  # noqa: E402


class OnAFake(unittest.TestCase):
    """The probe and `run.py --here`, on a crag that is good or bad in one way."""

    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.mkdtemp(prefix="crag-devices-test-")
        subprocess.run(["cargo", "build", "--quiet", "--release", "--locked", "--manifest-path", os.path.join(HERE, "probe", "Cargo.toml"),
                        "--target-dir", os.path.join(cls.dir, "target")], check=True)
        shutil.copy(os.path.join(cls.dir, "target", "release", "probe"), cls.dir)
        shutil.copy(os.path.join(HERE, "fake_crag.py"), os.path.join(cls.dir, "crag"))
        os.chmod(os.path.join(cls.dir, "crag"), 0o755)
        cls.answers = os.path.join(cls.dir, "answers.json")
        cls.good = cls.tried("", "--answers", cls.answers)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.dir)

    @classmethod
    def tried(cls, fault, *more):
        """Name to what was wrong, for every place."""
        out = os.path.join(cls.dir, "results.json")
        subprocess.run([sys.executable, os.path.join(HERE, "run.py"), "--here", cls.dir, "--seconds", "6", "--json", out, *more],
                       env={**os.environ, "FAKE_CRAG_FAULT": fault}, stdout=subprocess.DEVNULL, check=False)
        with open(out, encoding="utf-8") as f:
            return {r["place"]: " ".join(r["wrong"]) for r in json.load(f)}

    def test_one_with_nothing_wrong_passes_everywhere(self):
        self.assertEqual(self.good, {"the same answers": "", "10 sessions at once": "", "killed again and again": ""})

    def test_one_that_answers_before_it_writes_is_caught_by_killing_it(self):
        wrong = self.tried("early", "--only", "killed", "--compare", self.answers)["killed again and again"]
        self.assertIn("acknowledged notes are not in the ledger", wrong)
        self.assertIn("every acknowledged note is found again", wrong)

    def test_one_that_loses_notes_when_busy_is_caught_by_a_crowd(self):
        wrong = self.tried("careless", "--only", "sessions", "--compare", self.answers)["10 sessions at once"]
        self.assertIn("acknowledged notes are not in the ledger", wrong)

    def test_one_that_answers_differently_is_caught_by_comparing(self):
        wrong = self.tried("wrong", "--only", "answers", "--compare", self.answers)["the same answers"]
        self.assertIn("1 of 30 answers differ, the first in: recall: ladder", wrong)


class OnALedger(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="crag-devices-test-")
        self.addCleanup(shutil.rmtree, self.dir)
        self.path = os.path.join(self.dir, "ledger.db")
        db = sqlite3.connect(self.path)
        db.execute("CREATE TABLE insights (id INTEGER PRIMARY KEY, headline TEXT, content TEXT)")
        db.executemany("INSERT INTO insights (headline, content) VALUES (?, ?)", [(f"note {n}", f"story {n} " * 40) for n in range(400)])
        db.commit()
        db.close()

    def test_a_whole_one_passes(self):
        self.assertEqual(run.judge_ledger(self.path, [(1, "story 0"), (400, "note 399")]), [])

    def test_a_missing_note_and_a_changed_one_are_said(self):
        self.assertIn("2 of 3 acknowledged notes", run.judge_ledger(self.path, [(1, "story 0"), (401, "story 400"), (2, "story 7")])[0])

    def test_a_damaged_file_is_said(self):
        with open(self.path, "r+b") as f:
            f.seek(4096 * 9)
            f.write(b"\xff" * 4096)
        self.assertTrue(run.judge_ledger(self.path, [(1, "story 0")]))

    def test_a_ledger_that_is_not_there_is_said(self):
        self.assertIn("no ledger", run.judge_ledger(self.path + "x", [])[0])


class OnWhatTheProbeSays(unittest.TestCase):
    def test_a_probe_that_was_cut_short_or_said_nothing_did_not_pass(self):
        well = '{"check":"a","ok":true,"why":""}\n{"end":true}'
        self.assertEqual(run.judge(run.read(well)), [])
        self.assertIn("cut short", run.judge(run.read(well.split("\n")[0]))[0])
        self.assertEqual(run.judge(run.read('{"end":true}')), ["nothing was checked"])
        self.assertIn("memory", run.judge(run.read(well + '\n{"number":"ended_for_memory","value":2}'))[0])
        self.assertIn("a: no", run.judge(run.read('{"check":"a","ok":false,"why":"no"}\n{"end":true}'))[0])

    def test_answers_with_nothing_to_compare_them_with_did_not_pass(self):
        self.assertTrue(run.judge_answers(["a"], None))

    def test_every_place_has_a_name_of_its_own(self):
        names = [n for n, _ in run.places(Nothing(), type("args", (), {"seconds": 1})())[1]]
        self.assertEqual(len(names), len(set(names)))
        self.assertGreaterEqual(len(names), 20)


class Nothing(run.Program):
    """A program for this processor that is not there."""

    def __init__(self):
        self.folder, self.platform, self.qemu, self.emulated, self.name, self.patience = "", "linux/amd64", "x86_64", False, "amd64", 60


run.empty_image = lambda program: "nothing"

if __name__ == "__main__":
    unittest.main()
