"""The money spent, kept in a file so that a stopped runner knows it when started again.

Before a call, the most it can cost is reserved; after its answer, its cost is settled
in place of that. A reservation that was never settled stays counted in full.

The limit of all runs is held against what is settled and reserved together, so that it
is never passed. The limit of one run is held against what is settled alone: a
reservation is far above the usual cost, and would end a run that had spent little of
its limit. So the last call of a run can take it over its limit.

Each line says when it was written, and that of a settled call also what was heard of
the answer: its tokens, how long it took and how it ended. No text of it is kept.

One JSON object on each line, only ever added to. One process at a time holds the file,
by a lock on it, so that two cannot each spend up to the same limit.
"""

import fcntl
import threading
from collections.abc import Mapping
from dataclasses import dataclass
from datetime import UTC, datetime
from enum import StrEnum
from pathlib import Path
from typing import NewType, Protocol

from runner import RunnerError, lines
from runner.prices import NOTHING, Usd

RunName = NewType("RunName", str)


@dataclass
class Spent:
    cost_usd: Usd = NOTHING
    calls: int = 0


class Limit(StrEnum):
    """Which limit a call was refused for: that of its run, or that of all runs."""

    RUN = "run"
    TOTAL = "total"


class Spending(Protocol):
    """What has been spent, asked of the ledger or of the gate that holds it."""

    def spent(self, run: RunName) -> Spent: ...

    def total(self) -> Usd: ...


class Counting(Protocol):
    """How the gate counts a call: in the ledger, or through the runner that has it."""

    def reserve(
        self, run: RunName, most: Usd, run_limit: Usd, total_limit: Usd
    ) -> int | Limit: ...

    def settle(
        self, run: RunName, call: int, cost_usd: Usd, heard: Mapping[str, object]
    ) -> None: ...


class Ledger:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.lock = threading.RLock()
        self.settled: dict[RunName, Spent] = {}
        self.open: dict[tuple[RunName, int], Usd] = {}
        self.number = 0
        path.parent.mkdir(parents=True, exist_ok=True)
        self.held = path.open("a", encoding="utf-8")
        try:
            fcntl.flock(self.held, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as error:
            self.held.close()
            raise RunnerError(f"{path}: another runner holds this ledger") from error
        for entry in lines.read(path):
            self.count(entry)

    def close(self) -> None:
        """Gives the file up to the next process."""
        self.held.close()

    def count(self, entry: Mapping[str, object]) -> None:
        try:
            key, number = RunName(str(entry["run"])), int(str(entry["call"]))
            cost = Usd(float(str(entry["cost_usd"])))
            settles = entry["event"] == "settle"
        except (ValueError, KeyError) as error:
            raise RunnerError(f"{self.path}: not a ledger line: {entry!r}") from error
        self.number = max(self.number, number)
        if not settles:
            self.open[key, number] = cost
            return
        self.open.pop((key, number), None)
        spent = self.settled.setdefault(key, Spent())
        spent.cost_usd = Usd(spent.cost_usd + cost)
        spent.calls += cost > 0

    def write(
        self,
        event: str,
        run: RunName,
        call: int,
        cost_usd: Usd,
        heard: Mapping[str, object] | None = None,
    ) -> None:
        entry = {
            **(heard or {}),
            "event": event,
            "run": run,
            "call": call,
            "cost_usd": cost_usd,
            "at": datetime.now(UTC).isoformat(),
        }
        lines.append(self.path, entry)
        self.count(entry)

    def spent(self, run: RunName) -> Spent:
        """What a run has cost: its settled calls, and in full those never settled."""
        with self.lock:
            settled = self.settled.get(run, Spent())
            unsettled = [cost for (key, _), cost in self.open.items() if key == run]
        cost = Usd(settled.cost_usd + sum(unsettled))
        return Spent(cost, settled.calls + len(unsettled))

    def total(self) -> Usd:
        with self.lock:
            settled = sum(spent.cost_usd for spent in self.settled.values())
            return Usd(settled + sum(self.open.values()))

    def reserve(
        self, run: RunName, most: Usd, run_limit: Usd, total_limit: Usd
    ) -> int | Limit:
        """The number of the call, or the limit that it is refused for.

        A run is refused once its settled calls have reached its limit; its calls that
        are still on their way are not in that. All runs are refused a call that could
        pass their limit.
        """
        with self.lock:
            if self.settled.get(run, Spent()).cost_usd >= run_limit:
                return Limit.RUN
            if self.total() + most > total_limit:
                return Limit.TOTAL
            call = self.number + 1
            self.write("reserve", run, call, most)
            return call

    def settle(
        self,
        run: RunName,
        call: int,
        cost_usd: Usd,
        heard: Mapping[str, object] | None = None,
    ) -> None:
        with self.lock:
            self.write("settle", run, call, cost_usd, heard)
