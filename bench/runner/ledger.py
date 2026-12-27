"""The money spent, kept in a file so that a stopped runner knows it when started again.

Before a call, the most it can cost is reserved; after its answer, its cost is settled
in place of that. A reservation that was never settled stays counted in full. One JSON
object on each line, only ever added to.
"""

import json
import os
import threading
from dataclasses import dataclass
from pathlib import Path
from typing import NewType

from runner import RunnerError
from runner.prices import NOTHING, Usd

RunName = NewType("RunName", str)


@dataclass
class Spent:
    cost_usd: Usd = NOTHING
    calls: int = 0


class Ledger:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.lock = threading.Lock()
        self.settled: dict[RunName, Spent] = {}
        self.open: dict[tuple[RunName, int], Usd] = {}
        self.number = 0
        if path.exists():
            with path.open(encoding="utf-8") as lines:
                for line in lines:
                    self.read(line)

    def read(self, line: str) -> None:
        try:
            entry = json.loads(line)
            key, number = RunName(str(entry["run"])), int(entry["call"])
            cost = Usd(float(entry["cost_usd"]))
            settles = entry["event"] == "settle"
        except (ValueError, KeyError, TypeError) as error:
            raise RunnerError(f"{self.path}: not a ledger line: {line!r}") from error
        self.number = max(self.number, number)
        if not settles:
            self.open[key, number] = cost
            return
        self.open.pop((key, number), None)
        spent = self.settled.setdefault(key, Spent())
        spent.cost_usd = Usd(spent.cost_usd + cost)
        spent.calls += cost > 0

    def write(self, event: str, run: RunName, call: int, cost_usd: Usd) -> None:
        line = json.dumps(
            {"event": event, "run": run, "call": call, "cost_usd": cost_usd}
        )
        with self.path.open("a", encoding="utf-8") as file:
            file.write(line + "\n")
            file.flush()
            os.fsync(file.fileno())
        self.read(line)

    def spent(self, run: RunName) -> Spent:
        """What a run has cost: its settled calls, and in full those never settled."""
        settled = self.settled.get(run, Spent())
        unsettled = [cost for (key, _), cost in self.open.items() if key == run]
        cost = Usd(settled.cost_usd + sum(unsettled))
        return Spent(cost, settled.calls + len(unsettled))

    def total(self) -> Usd:
        settled = sum(spent.cost_usd for spent in self.settled.values())
        return Usd(settled + sum(self.open.values()))

    def reserve(
        self, run: RunName, most: Usd, run_limit: Usd, total_limit: Usd
    ) -> int | None:
        """The number of the call, or None when it could pass a limit."""
        with self.lock:
            if (
                self.spent(run).cost_usd + most > run_limit
                or self.total() + most > total_limit
            ):
                return None
            call = self.number + 1
            self.write("reserve", run, call, most)
            return call

    def settle(self, run: RunName, call: int, cost_usd: Usd) -> None:
        with self.lock:
            self.write("settle", run, call, cost_usd)
