"""Tests of when a job of Harbor is started again."""

import json
import tempfile
import unittest
from pathlib import Path

from taskcheck import CheckError
from taskcheck.__main__ import STARTS, until_a_trial


class Harbor:
    """Begins no trial for its first starts, then one trial that fails its task."""

    def __init__(self, job: Path, refusals: int) -> None:
        self.job = job
        self.refusals = refusals
        self.starts = 0

    def __call__(self, _: list[str]) -> list[str]:
        self.starts += 1
        self.job.mkdir()
        if self.starts > self.refusals:
            (self.job / "trial").mkdir()
            result = {"verifier_result": {"rewards": {"reward": 0.0}}}
            (self.job / "trial" / "result.json").write_text(json.dumps(result))
        return ["network_mode='allowlist' is not supported"]


class RunTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.out = Path(temporary.name)

    def started(self, refusals: int) -> Harbor:
        harbor = Harbor(self.out / "oracle", refusals)
        until_a_trial([], self.out / "oracle", harbor)
        return harbor

    def test_a_job_without_a_trial_is_started_again(self) -> None:
        self.assertEqual(self.started(refusals=1).starts, 2)

    def test_a_trial_that_was_scored_is_not_run_again(self) -> None:
        self.assertEqual(self.started(refusals=0).starts, 1)

    def test_no_trial_after_every_start_fails_with_what_harbor_said(self) -> None:
        with self.assertRaisesRegex(CheckError, "not supported"):
            self.started(refusals=STARTS)


if __name__ == "__main__":
    unittest.main()
