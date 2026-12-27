"""The judge's commands, run as they are documented, each in a process of its own."""

import json
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

from judge.records import RunId
from judge.rule import Verdict
from judge.state import Check, State, parse_state
from runner import RunnerError
from runner.journal import run_id_of

BENCH = Path(__file__).resolve().parent.parent


@dataclass(frozen=True)
class Answer:
    verdict: Verdict
    reason: str
    runs_to_do: list[RunId]
    tasks_to_check: list[str]


@dataclass(frozen=True)
class Judge:
    plan: Path
    state: Path
    records: Path

    def command(self, *arguments: str) -> str:
        done = subprocess.run(
            [sys.executable, "-m", "judge", *arguments],
            cwd=BENCH,
            capture_output=True,
            text=True,
            check=False,
        )
        if done.returncode != 0:
            raise RunnerError(done.stderr.strip() or f"judge ended {done.returncode}")
        return done.stdout

    def files(self) -> tuple[str, str]:
        return str(self.plan.resolve()), str(self.state.resolve())

    def read_state(self) -> State:
        return parse_state(self.state.read_text(encoding="utf-8"))

    def verdict(self) -> Answer:
        records = str(self.records.resolve())
        report = json.loads(self.command("verdict", *self.files(), records))
        return Answer(
            Verdict(report["verdict"]),
            report["reason"],
            [
                run_id_of(run | {"try": run["try_number"]})
                for run in report["runs_to_do"]
            ],
            report["tasks_to_check"],
        )

    def check(self, task: str, result: Check) -> None:
        records = str(self.records.resolve())
        self.command("check", *self.files(), records, task, result.value)
