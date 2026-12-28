"""Does pairs of runs: opens the gate for each run, runs it and writes its record."""

import threading
from collections.abc import Callable, Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

from judge.records import Agent, End, RunId
from runner.gate import RunGate, Token
from runner.journal import NEVER_ANSWERED, Journal, Record, run_name
from runner.ledger import RunName, Spending
from runner.prices import Usd
from runner.trial import AgentEnd, ComputerFailed, Finished, Job, Trial, end_of

# How often a computer that the model was not called from, or a test, is tried.
ATTEMPTS = 3
# Seconds before the next try, times the tries made.
WAIT = 10.0
# After so many runs in a row that the model never answered, no run begins.
SILENT_IN_A_ROW = 2
# Two pairs of two runs: at most four runs at once on a machine.
PAIRS_AT_ONCE = 2
# Where the kernel counts what it killed in the runner's own control group.
CGROUPS = Path("/sys/fs/cgroup")


def killed_for_memory(own: Path = Path("/proc/self/cgroup")) -> int:
    """How many processes of the runner's group, and below, memory ran out for."""
    try:
        group = own.read_text(encoding="utf-8").rpartition("::")[2].strip()
        events = CGROUPS / group.lstrip("/") / "memory.events"
        counted = dict(x.split() for x in events.read_text("utf-8").splitlines())
        return int(counted["oom_kill"])
    except (OSError, KeyError, ValueError):
        return 0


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
        self,
        stage: Stage,
        gate: Gating,
        journal: Journal,
        trial: Trial,
        held_back: Callable[[], bool] = lambda: False,
    ) -> None:
        # Says whether the machine is wanted for other work, so that no run begins.
        self.held_back = held_back
        # One run of the machine at a time, the two of a pair one after the other.
        self.one_at_a_time = False
        # Counts the processes that memory has run out for.
        self.killed: Callable[[], int] = killed_for_memory
        # The runs not begun because the machine is wanted.
        self.put_off: list[RunId] = []
        # The runs in a row that the model never answered, and, once they are too
        # many, what the provider said of the last one.
        self.silent = 0
        self.halted: str | None = None
        self.stage = stage
        self.gate = gate
        self.journal = journal
        self.trial = trial
        self.lock = threading.Lock()
        self.stopping = threading.Event()
        self.wait = WAIT
        # The runs that are done and whose test could not be run yet.
        self.ungraded: list[RunId] = []
        # The limits of the pairs that are running.
        self.held: dict[int, tuple[list[RunId], Usd]] = {}

    def run(self, run_id: RunId) -> None:
        if self.stopping.is_set():
            return
        stage = self.stage
        task = stage.tasks[run_id.task]
        version = stage.versions[run_id.agent]
        name = run_name(stage.comparison, run_id)
        held = self.journal.ungraded(stage.comparison).get(run_id)
        if held:
            # The agent is done: only the test is run, and the model is not called.
            job = Job(
                run_id,
                task.folder,
                task.time_limit,
                held.version,
                held.model,
                Token(""),
            )
            self.grade(job, held.seconds, held.explain)
            return
        self.journal.start(stage.comparison, run_id, version, stage.model)
        token = self.gate.open(name, task.run_limit)
        job = Job(run_id, task.folder, task.time_limit, version, stage.model, token)
        killed = self.killed()
        finished, explain = self.tried(job, name)
        cut = self.killed() > killed
        seen = self.gate.close(token)
        if self.stopping.is_set():
            # Cut off by the runner: no record, so that the next one finds it so.
            return
        self.heard(seen)
        spent = self.gate.ledger.spent(name)
        end, seconds = End.COMPUTER_FAILED, 0.0
        if finished is not None:
            end = end_of(
                finished,
                refused_for_cost=seen.refused_for_cost,
                provider_failed=seen.provider_failed,
                never_answered=seen.never_answered,
                calls=spent.calls,
            )
            seconds = max(finished.seconds, 0.001)
            explain.update(finished.explain)
        if seen.never_answered:
            explain[NEVER_ANSWERED] = True
        if seen.provider_failed or seen.never_answered:
            explain["provider_said"] = seen.said
        if cut:
            # The place cut it, whatever it looks like: it is run again, and what it
            # spent stays in the ledger.
            end = End.COMPUTER_FAILED
            explain["cut_by"] = "memory ran out on the runner's side"
        if end is End.TESTS_NOT_RUN and spent.calls and self.trial.can_regrade(job):
            # Kept before the next try, so that a stop in it does not lose the run.
            self.journal.hold(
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
            self.grade(job, seconds, explain)
            return
        self.record(job, end, seconds, explain)

    def heard(self, seen: RunGate) -> None:
        """Counts the runs in a row that the model never answered."""
        with self.lock:
            if seen.never_answered:
                self.silent += 1
            elif seen.answered:
                self.silent = 0
            if self.silent >= SILENT_IN_A_ROW:
                self.halted = seen.said

    def tried(
        self, job: Job, name: RunName
    ) -> tuple[Finished | None, dict[str, object]]:
        """Runs the trial, again while it breaks before the model was called."""
        for attempt in range(1, ATTEMPTS + 1):
            finished: Finished | None = None
            explain: dict[str, object] = {}
            try:
                finished = self.trial.run(job)
            except ComputerFailed as error:
                explain["failed"] = str(error)
            except Exception as error:
                # One broken run does not stop the others; its record says what broke.
                explain["failed"] = repr(error)
            broke = finished is None or (
                finished.agent is AgentEnd.DONE and finished.reward is None
            )
            if not broke or attempt == ATTEMPTS or self.gate.ledger.spent(name).calls:
                break
            if self.stopping.wait(self.wait * attempt):
                break
        if attempt > 1:
            explain["tries_of_the_computer"] = attempt
        return finished, explain

    def grade(self, job: Job, seconds: float, explain: Mapping[str, object]) -> None:
        """Runs the test of a finished run; without a result the run stays held."""
        for attempt in range(1, ATTEMPTS + 1):
            if self.stopping.wait(self.wait * (attempt - 1)):
                return
            try:
                reward = self.trial.regrade(job)
            except Exception:
                reward = None
            if reward is not None:
                calls = self.gate.ledger.spent(
                    run_name(self.stage.comparison, job.run_id)
                ).calls
                finished = Finished(AgentEnd.DONE, seconds, reward)
                end = end_of(
                    finished,
                    refused_for_cost=False,
                    provider_failed=False,
                    never_answered=False,
                    calls=calls,
                )
                self.record(job, end, seconds, {**explain, "graded_again": attempt})
                return
        with self.lock:
            self.ungraded.append(job.run_id)

    def record(
        self, job: Job, end: End, seconds: float, explain: Mapping[str, object]
    ) -> None:
        spent = self.gate.ledger.spent(run_name(self.stage.comparison, job.run_id))
        self.journal.record(
            Record(
                self.stage.comparison,
                job.run_id,
                job.version,
                job.model,
                end,
                seconds,
                spent.calls,
                spent.cost_usd,
                explain,
            )
        )

    def may_spend(self, number: int, pair: list[RunId]) -> bool:
        """Holds the limits of a pair, or says that the budget cannot take them."""
        # A run that only waits for its test spends nothing.
        graded_later = self.journal.ungraded(self.stage.comparison)
        pair = [run for run in pair if run not in graded_later]
        limit = Usd(sum(self.stage.tasks[run.task].run_limit for run in pair))
        with self.lock:
            # What running pairs have spent is in the total and in their limits.
            twice = sum(
                self.gate.ledger.spent(run_name(self.stage.comparison, run)).cost_usd
                for running, _ in self.held.values()
                for run in running
            )
            held = sum(most for _, most in self.held.values())
            if pair and (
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

        The two runs of a pair run together, or one after the other. No pair begins
        whose limits the budget of all runs cannot take, so that the budget never
        cuts a run. No run begins while the machine is wanted: those are in put_off,
        and the runs that were going go on. None begins either once the model has
        answered none of SILENT_IN_A_ROW runs: then `halted` says why.
        """
        left: list[RunId] = []

        def begin(run_id: RunId) -> None:
            if self.halted is not None:
                return
            if self.held_back():
                self.put_off.append(run_id)
            else:
                self.run(run_id)

        def one(number: int) -> None:
            pair = pairs[number]
            if self.halted is not None:
                return
            if self.put_off or self.held_back():
                self.put_off.extend(pair)
                return
            if self.stopping.is_set() or stop() or not self.may_spend(number, pair):
                left.extend(pair)
                return
            if self.one_at_a_time:
                for run_id in pair:
                    begin(run_id)
            else:
                with ThreadPoolExecutor(len(pair)) as runs:
                    list(runs.map(self.run, pair))
            with self.lock:
                del self.held[number]

        at_once = 1 if self.one_at_a_time else PAIRS_AT_ONCE
        with ThreadPoolExecutor(at_once) as workers:
            try:
                list(workers.map(one, range(len(pairs))))
            except BaseException:
                # Without this the pool waits for the runs to end by themselves.
                self.stopping.set()
                self.trial.stop()
                raise
        return left
