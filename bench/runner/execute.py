"""Does pairs of runs: opens the gate for each run, runs it and writes its record."""

import threading
from collections.abc import Callable, Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from judge.records import Agent, End, RunId
from runner.gate import RunGate, Token
from runner.journal import Journal, Record, run_name
from runner.ledger import RunName, Spending
from runner.prices import Usd
from runner.trial import ComputerFailed, Finished, Job, Trial, end_of

# Two pairs of two runs: at most four runs at once on a machine.
PAIRS_AT_ONCE = 2


@dataclass(frozen=True)
class Task:
    folder: Path
    time_limit: float
    run_limit: Usd


@dataclass(frozen=True)
class Stage:
    """What the runs of one comparison, or of the pilot, have in common."""

    comparison: int
    tasks: Mapping[str, Task]
    versions: Mapping[Agent, str]
    model: str


class Gating(Protocol):
    """The gate as the runner steers it, in this process or in its own container."""

    total_limit_usd: Usd

    @property
    def ledger(self) -> Spending: ...

    def open(self, run: RunName, limit_usd: Usd) -> Token: ...

    def close(self, token: Token) -> RunGate: ...


class Executor:
    def __init__(
        self, stage: Stage, gate: Gating, journal: Journal, trial: Trial
    ) -> None:
        self.stage = stage
        self.gate = gate
        self.journal = journal
        self.trial = trial
        self.lock = threading.Lock()
        self.stopping = threading.Event()
        # The limits of the pairs that are running.
        self.held: dict[int, tuple[list[RunId], Usd]] = {}

    def run(self, run_id: RunId) -> None:
        if self.stopping.is_set():
            return
        stage = self.stage
        task = stage.tasks[run_id.task]
        version = stage.versions[run_id.agent]
        name = run_name(stage.comparison, run_id)
        self.journal.start(stage.comparison, run_id, version, stage.model)
        token = self.gate.open(name, task.run_limit)
        job = Job(run_id, task.folder, task.time_limit, version, stage.model, token)
        finished: Finished | None = None
        explain: dict[str, object] = {}
        try:
            finished = self.trial.run(job)
        except ComputerFailed as error:
            explain["failed"] = str(error)
        except Exception as error:
            # One broken run does not stop the others; its record says what broke.
            explain["failed"] = repr(error)
        seen = self.gate.close(token)
        if self.stopping.is_set():
            # Cut off by the runner: no record, so that the next one finds it so.
            return
        spent = self.gate.ledger.spent(name)
        end, seconds = End.COMPUTER_FAILED, 0.0
        if finished is not None:
            end = end_of(
                finished,
                refused_for_cost=seen.refused_for_cost,
                unanswered=seen.unanswered,
                calls=spent.calls,
            )
            seconds = max(finished.seconds, 0.001)
            explain.update(finished.explain)
        self.journal.record(
            Record(
                stage.comparison,
                run_id,
                version,
                stage.model,
                end,
                seconds,
                spent.calls,
                spent.cost_usd,
                explain,
            )
        )

    def may_spend(self, number: int, pair: list[RunId]) -> bool:
        """Holds the limits of a pair, or says that the budget cannot take them."""
        limit = Usd(sum(self.stage.tasks[run.task].run_limit for run in pair))
        with self.lock:
            # What running pairs have spent is in the total and in their limits.
            twice = sum(
                self.gate.ledger.spent(run_name(self.stage.comparison, run)).cost_usd
                for running, _ in self.held.values()
                for run in running
            )
            held = sum(most for _, most in self.held.values())
            if (
                self.gate.ledger.total() - twice + held + limit
                > self.gate.total_limit_usd
            ):
                return False
            self.held[number] = (pair, limit)
            return True

    def do(
        self,
        pairs: list[list[RunId]],
        stop: Callable[[], bool] = lambda: False,
    ) -> list[RunId]:
        """Does the pairs and returns the runs not begun for lack of budget.

        The two runs of a pair run together. No pair begins whose limits the budget
        of all runs cannot take, so that the budget never cuts a run.
        """
        left: list[RunId] = []

        def one(number: int) -> None:
            pair = pairs[number]
            if self.stopping.is_set() or stop() or not self.may_spend(number, pair):
                left.extend(pair)
                return
            with ThreadPoolExecutor(len(pair)) as runs:
                list(runs.map(self.run, pair))
            with self.lock:
                del self.held[number]

        with ThreadPoolExecutor(PAIRS_AT_ONCE) as workers:
            try:
                list(workers.map(one, range(len(pairs))))
            except BaseException:
                # Without this the pool waits for the runs to end by themselves.
                self.stopping.set()
                self.trial.stop()
                raise
        return left
