"""The check of a task that the judge asks for, as the pipeline checks every task."""

import tempfile
from dataclasses import dataclass
from pathlib import Path

from judge.state import Check
from taskcheck.__main__ import AGENTS, check


@dataclass(frozen=True)
class HarborChecker:
    tasks: Path

    def check(self, task: str, *, solution: bool) -> Check:
        agent = "oracle" if solution else "nop"
        with tempfile.TemporaryDirectory() as out:
            found = check(self.tasks / task, agent, AGENTS[agent], Path(out))
        return Check.BROKEN if found else Check.SOUND
