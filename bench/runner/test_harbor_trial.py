import json
import tempfile
import unittest
from pathlib import Path

from judge.records import Agent, RunId
from runner import RunnerError
from runner.gate import Token
from runner.harbor_trial import HarborTrial, computer_of, kill_of, read_result
from runner.trial import AgentEnd, ComputerFailed, Job

TIMES = {
    "started_at": "2026-01-01T00:00:00Z",
    "finished_at": "2026-01-01T00:01:30Z",
}


def task(into: Path, kind: str = "mend", extra: str = "") -> Path:
    folder = into / "a-task"
    for part in ("environment", "solution", "wrong", "tests/wrong"):
        (folder / part).mkdir(parents=True)
    (folder / "environment" / "Dockerfile").write_text("FROM debian\n")
    (folder / "task.toml").write_text(f'[metadata]\nkind = "{kind}"\n{extra}')
    return folder


def written(into: Path, result: dict[str, object]) -> Path:
    trial = into / "job" / "a-task__x"
    trial.mkdir(parents=True)
    (trial / "result.json").write_text(json.dumps(result))
    return into / "job"


class HarborTrialTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.folder = Path(self.temporary.name)

    def test_the_computer_has_sudo_and_no_answers(self) -> None:
        original = task(self.folder)

        copy = computer_of(original, self.folder / "computers")

        built = (copy / "environment" / "Dockerfile").read_text()
        self.assertIn("apt-get install -y --no-install-recommends sudo", built)
        self.assertFalse((copy / "solution").exists())
        self.assertFalse((copy / "wrong").exists())
        self.assertTrue((copy / "tests" / "wrong").exists())
        self.assertEqual(
            (original / "environment" / "Dockerfile").read_text(), "FROM debian\n"
        )

    def test_the_gate_is_the_one_host_the_agent_may_reach(self) -> None:
        original = task(self.folder)
        trial = HarborTrial(
            0, self.folder / "jobs", "http://10.0.0.1:81", Path("/claude")
        )
        job = Job(
            RunId("a-task", 1, 1, Agent.CLAUDE_CODE),
            original,
            3600,
            "1.0.0",
            "a/model",
            Token("t0"),
        )

        words = trial.command(job, original, "name")

        self.assertEqual(words[words.index("--allow-agent-host") + 1], "10.0.0.1")
        settings = json.loads(words[-1].removeprefix("settings="))
        self.assertEqual(settings["gate_url"], "http://10.0.0.1:81/t0")

    def test_only_a_resumed_task_is_killed(self) -> None:
        self.assertEqual(kill_of(task(self.folder), 3600), {})

    def test_a_resumed_task_is_killed_at_its_mark_or_a_third(self) -> None:
        folder = task(self.folder, "resumed", 'kill_mark = "pytest"')

        self.assertEqual(
            kill_of(folder, 3600), {"kill_mark": "pytest", "kill_latest": 1200}
        )

    def test_a_resumed_task_without_a_mark_is_refused(self) -> None:
        with self.assertRaises(RunnerError):
            kill_of(task(self.folder, "resumed"), 3600)

    def test_the_reward_and_the_time_of_the_agent_are_read(self) -> None:
        job = written(
            self.folder,
            {
                "agent_execution": TIMES,
                "verifier_result": {"rewards": {"reward": 1}},
            },
        )

        found = read_result(job)

        self.assertEqual(
            (found.agent, found.seconds, found.reward), (AgentEnd.DONE, 90.0, 1.0)
        )

    def test_an_agent_out_of_time_is_told_from_one_that_failed(self) -> None:
        for name, wanted in (
            ("AgentTimeoutError", AgentEnd.TIMED_OUT),
            ("NonZeroAgentExitCodeError", AgentEnd.FAILED),
        ):
            with self.subTest(name), tempfile.TemporaryDirectory() as into:
                job = written(
                    Path(into),
                    {
                        "agent_execution": TIMES,
                        "exception_info": {"exception_type": name},
                    },
                )

                self.assertIs(read_result(job).agent, wanted)

    def test_an_agent_that_never_ran_is_a_computer_that_failed(self) -> None:
        job = written(self.folder, {"exception_info": {"exception_type": "Boom"}})

        with self.assertRaises(ComputerFailed):
            read_result(job)


if __name__ == "__main__":
    unittest.main()
