import json
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from judge.records import Agent, RunId
from runner import RunnerError
from runner.gate import Token
from runner.harbor_trial import (
    AdamHere,
    HarborTrial,
    computer_of,
    kill_of,
    read_result,
)
from runner.trial import WAITED_FROM, AgentEnd, ComputerFailed, Job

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

    def test_only_a_run_with_its_output_and_a_test_apart_is_graded_again(self) -> None:
        separate = '[verifier]\nenvironment_mode = "separate"\n'
        original = task(self.folder, extra=separate)
        trial = HarborTrial(0, self.folder / "jobs", "http://gate:81", Path("/c"))
        job = Job(
            RunId("a-task", 1, 1, Agent.CLAUDE_CODE),
            original,
            3600,
            "1.0.0",
            "a/model",
            Token("t0"),
        )
        self.assertFalse(trial.can_regrade(job))

        left = self.folder / "jobs" / trial.name_of(job) / "a-task__x" / "artifacts"
        left.mkdir(parents=True)
        (left / "manifest.json").write_text("[]")
        self.assertTrue(trial.can_regrade(job))

        (original / "task.toml").write_text('[metadata]\nkind = "mend"\n')
        self.assertFalse(trial.can_regrade(job))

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

    def test_both_agents_are_given_the_same_computer_and_run(self) -> None:
        original = task(self.folder, kind="resumed", extra='kill_mark = "make"\n')
        rules = self.folder / "rules.md"
        rules.write_text("Be careful.\n")
        here = AdamHere(self.folder, "https://10.0.0.1:8443", self.folder, "label")
        trial = HarborTrial(
            0,
            self.folder / "jobs",
            "http://10.0.0.1:81",
            Path("/claude"),
            rules,
            adam=here,
        )
        (self.folder / "jobs").mkdir()
        given = []
        for agent in (Agent.CLAUDE_CODE, Agent.ADAM):
            run = RunId("a-task", 1, 1, agent)
            job = Job(run, original, 3600, "1.0.0", "a/model", Token("t0"))
            words = trial.command(job, original, "name", "a-network")
            settings = json.loads(words[-1].removeprefix("settings="))
            words[words.index("--agent") + 1] = "the agent"
            given.append((words[:-1], settings))

        (claude, its), (adam, adams) = given
        self.assertEqual(claude, adam)
        apart = {"binary", "install", "authority", "label", "gate_url"}
        self.assertEqual(
            {name: value for name, value in its.items() if name not in apart},
            {name: value for name, value in adams.items() if name not in apart},
        )
        self.assertEqual(its["kill_latest"], 1200)
        self.assertEqual(its["gate_url"], "http://10.0.0.1:81/t0")
        self.assertEqual(adams["gate_url"], "https://10.0.0.1:8443/t0")

    def test_a_task_that_says_so_may_also_reach_the_mirror(self) -> None:
        original = task(self.folder, extra="mirror = true\n")
        trial = HarborTrial(0, self.folder / "jobs", "http://gate:81", Path("/c"))
        job = Job(
            RunId("a-task", 1, 1, Agent.CLAUDE_CODE),
            original,
            3600,
            "1.0.0",
            "a/model",
            Token("t0"),
        )

        words = trial.command(job, original, "name")

        allowed = [
            words[i + 1] for i, w in enumerate(words) if w == "--allow-agent-host"
        ]
        self.assertEqual(allowed, ["gate", "mirror"])

    def test_stopping_ends_a_harbor_that_is_running(self) -> None:
        trial = HarborTrial(0, self.folder, "http://gate:81", Path("/c"))
        program = "import time; print(1, flush=True); time.sleep(60)"
        words = [sys.executable, "-c", program]
        log = self.folder / "log"
        going = threading.Thread(target=trial.harbor, args=(words, log), daemon=True)
        going.start()
        # Said by the program itself, so that stop() finds it going.
        while not (log.exists() and log.read_bytes()):
            time.sleep(0.01)

        began = time.monotonic()
        trial.stop()
        going.join(10)

        self.assertFalse(going.is_alive())
        # Ended by the signal, not by its own end or by the kill that comes late.
        self.assertLess(time.monotonic() - began, 20)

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

    def test_a_run_over_in_a_wait_is_timed_to_its_start_and_ran_out_of_none(
        self,
    ) -> None:
        waited = {"metadata": {WAITED_FROM: "2026-01-01T00:00:20+00:00"}}
        for name in (None, "AgentTimeoutError"):
            with self.subTest(name), tempfile.TemporaryDirectory() as into:
                result: dict[str, object] = {
                    "agent_execution": TIMES,
                    "agent_result": waited,
                    "verifier_result": {"rewards": {"reward": 1}},
                }
                if name:
                    result["exception_info"] = {"exception_type": name}

                found = read_result(written(Path(into), result))

                self.assertEqual((found.agent, found.seconds), (AgentEnd.DONE, 20.0))
                self.assertNotIn("exception", found.explain)

    def test_an_agent_that_never_ran_is_a_computer_that_failed(self) -> None:
        job = written(self.folder, {"exception_info": {"exception_type": "Boom"}})

        with self.assertRaises(ComputerFailed):
            read_result(job)


if __name__ == "__main__":
    unittest.main()
