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

from runner import RunnerError


@dataclass
class Spent:
    cost_usd: float = 0.0
    calls: int = 0


class Ledger:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.lock = threading.Lock()
        self.settled: dict[str, Spent] = {}
        self.open: dict[tuple[str, int], float] = {}
        self.number = 0
        if path.exists():
            with path.open(encoding="utf-8") as lines:
                for line in lines:
                    self.read(line)

    def read(self, line: str) -> None:
        try:
            entry = json.loads(line)
            key, number = str(entry["run"]), int(entry["call"])
            cost = float(entry["cost_usd"])
            settles = entry["event"] == "settle"
        except (ValueError, KeyError, TypeError) as error:
            raise RunnerError(f"{self.path}: not a ledger line: {line!r}") from error
        self.number = max(self.number, number)
        if not settles:
            self.open[key, number] = cost
            return
        self.open.pop((key, number), None)
        spent = self.settled.setdefault(key, Spent())
        spent.cost_usd += cost
        spent.calls += cost > 0

    def write(self, event: str, run: str, call: int, cost_usd: float) -> None:
        line = json.dumps(
            {"event": event, "run": run, "call": call, "cost_usd": cost_usd}
        )
        with self.path.open("a", encoding="utf-8") as file:
            file.write(line + "\n")
            file.flush()
            os.fsync(file.fileno())
        self.read(line)

    def spent(self, run: str) -> Spent:
        """What a run has cost: its settled calls, and in full those never settled."""
        settled = self.settled.get(run, Spent())
        unsettled = [cost for (key, _), cost in self.open.items() if key == run]
        return Spent(settled.cost_usd + sum(unsettled), settled.calls + len(unsettled))

    def total(self) -> float:
        settled = sum(spent.cost_usd for spent in self.settled.values())
        return settled + sum(self.open.values())

    def reserve(
        self, run: str, most: float, run_limit: float, total_limit: float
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

    def settle(self, run: str, call: int, cost_usd: float) -> None:
        with self.lock:
            self.write("settle", run, call, cost_usd)
