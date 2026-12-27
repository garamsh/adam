"""Tests of the reading of Harbor's results."""

import json
import tempfile
import unittest
from pathlib import Path

from taskcheck.results import read_trials, unexpected


def job(folder: Path, *results: object) -> Path:
    for number, result in enumerate(results):
        (folder / f"trial-{number}").mkdir()
        (folder / f"trial-{number}" / "result.json").write_text(json.dumps(result))
    return folder


PASSED = {"verifier_result": {"rewards": {"reward": 1.0}}, "exception_info": None}
NOT_STARTED = {
    "verifier_result": None,
    "exception_info": {"exception_type": "RuntimeError", "exception_message": "build"},
}


class ResultsTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)

    def test_five_passes_are_what_a_solution_owes(self) -> None:
        trials = read_trials(job(self.folder, *[PASSED] * 5))
        self.assertEqual(unexpected(trials, 1), [])

    def test_a_trial_that_did_not_run_is_not_a_failure_of_doing_nothing(self) -> None:
        trials = read_trials(job(self.folder, *[NOT_STARTED] * 5))
        self.assertEqual(len(unexpected(trials, 0)), 5)

    def test_fewer_than_five_are_refused(self) -> None:
        trials = read_trials(job(self.folder, *[PASSED] * 4))
        self.assertEqual(unexpected(trials, 1), ["4 trials, not 5"])


if __name__ == "__main__":
    unittest.main()
