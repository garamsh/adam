import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from unittest import mock

from runner import RunnerError, binary, pilot
from runner import __main__ as main
from runner.execute import Executor, Task
from runner.gate import Gate, Upstream
from runner.ledger import Ledger, RunName
from runner.prices import HAIKU_5_5, Usd


class GateHere(Gate[Ledger]):
    """In place of the gate's container: the gate in this process."""

    def __init__(self, ledger: Path, _: Path, total: Usd, *__: object) -> None:
        upstream = Upstream("http://127.0.0.1:9", "not-a-real-key")
        super().__init__(("127.0.0.1", 0), upstream, Ledger(ledger), HAIKU_5_5, total)

    def __enter__(self) -> "GateHere":
        return self

    def __exit__(self, *_: object) -> None:
        self.server_close()
        self.ledger.close()


class MainTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.folder = Path(self.temporary.name)

    def pilot(self, out: str) -> int | None:
        """A pilot that reserves 1.5 dollars for one call, and no more."""
        words = ["pilot", "--out", str(self.folder / out), "--key-file", "k"]
        words += ["--claude-code", "1.0.0"]
        calls: list[int | None] = []

        def reserving(running: Executor, _: object) -> list[object]:
            gate = running.gate
            assert isinstance(gate, GateHere)
            limit = gate.total_limit_usd
            run = RunName(out)
            calls.append(gate.ledger.reserve(run, Usd(1.5), limit, limit))
            return []

        with (
            mock.patch.dict(os.environ, {main.KEY: "not-a-real-key"}),
            mock.patch.object(main, "PILOT_LEDGER", self.folder / "ledger.jsonl"),
            mock.patch.object(main, "kinds_in", return_value={}),
            mock.patch.object(binary, "fetch", return_value=self.folder),
            mock.patch.object(main, "DockerGate", GateHere),
            mock.patch.object(pilot, "to_do", reserving),
            mock.patch.object(Executor, "do", return_value=[]),
            redirect_stdout(StringIO()),
        ):
            main.run_pilot(main.parse_arguments(words))
            child = [
                sys.executable,
                "-c",
                f"import os; print('{main.KEY}' in os.environ)",
            ]
            done = subprocess.run(child, capture_output=True, text=True, check=True)
            self.assertEqual(done.stdout.strip(), "False")
        return calls[0]

    def test_the_pilot_limit_outlives_the_runner(self) -> None:
        first = self.pilot("first")
        again = self.pilot("first")

        self.assertIsNotNone(first)
        self.assertIsNone(again)

    def test_a_begun_pilot_is_continued_only_with_its_first_out(self) -> None:
        self.pilot("first")

        with self.assertRaisesRegex(RunnerError, "--out .*first"):
            self.pilot("second")

    def test_sigterm_lets_what_was_made_be_removed(self) -> None:
        for number in (signal.SIGTERM, signal.SIGINT):
            self.addCleanup(signal.signal, number, signal.getsignal(number))
        removed = []

        def killed(_: object) -> None:
            try:
                os.kill(os.getpid(), signal.SIGTERM)
                time.sleep(10)
            finally:
                removed.append(True)

        words = ["pilot", "--out", "o", "--key-file", "k", "--claude-code", "1.0.0"]
        arguments = main.parse_arguments(words)
        with (
            mock.patch.object(main, "parse_arguments", return_value=arguments),
            mock.patch.object(main, "run_pilot", killed),
            redirect_stderr(StringIO()),
        ):
            ended = main.main()

        self.assertEqual((ended, removed), (130, [True]))

    def test_a_task_that_needs_the_mirror_stops_a_runner_without_one(self) -> None:
        folder = self.folder / "a-task"
        folder.mkdir()
        (folder / "task.toml").write_text("[metadata]\nmirror = true\n")
        words = ["pilot", "--out", "o", "--key-file", "k", "--claude-code", "1.0.0"]
        tasks = {"a-task": Task(folder, 60, Usd(1))}

        with self.assertRaisesRegex(RunnerError, "--mirror is needed by a-task"):
            main.need_mirror(main.parse_arguments(words), tasks)

        main.need_mirror(main.parse_arguments([*words, "--mirror", "m"]), tasks)

    def test_adam_is_given_with_the_commit_it_is_built_from(self) -> None:
        words = ["pilot", "--out", "o", "--key-file", "k", "--claude-code", "1.0.0"]
        for half in (["--adam", "a"], ["--adam-version", "b"]):
            with (
                self.subTest(half=half),
                mock.patch.object(main, "kinds_in", return_value={}),
                self.assertRaisesRegex(RunnerError, "go together"),
            ):
                main.run_pilot(main.parse_arguments([*words, *half]))

    def test_the_runner_holds_while_the_command_succeeds(self) -> None:
        flag = self.folder / "wanted"
        held = main.held_by(f"test -e '{flag}'")

        self.assertFalse(held())
        flag.touch()
        self.assertTrue(held())
        self.assertFalse(main.held_by(None)())

    def test_a_budget_that_does_not_limit_is_refused(self) -> None:
        words = ["block", "--out", "o", "--key-file", "k", "--plan", "p"]
        words += ["--state", "s"]
        for limit in ("nan", "inf", "-inf", "0", "-1"):
            for flag, other in (
                ("--budget", "--run-limit"),
                ("--run-limit", "--budget"),
            ):
                with (
                    self.subTest(flag=flag, limit=limit),
                    redirect_stderr(StringIO()),
                    self.assertRaises(SystemExit),
                ):
                    main.parse_arguments([*words, f"{flag}={limit}", other, "1"])


if __name__ == "__main__":
    unittest.main()
