"""One block of the main run: what the judge asks for, done, and asked again."""

from collections.abc import Callable
from datetime import datetime
from random import Random
from typing import Protocol

from judge.plan import parse_plan
from judge.records import End
from judge.rule import Verdict
from judge.state import Check, Ending
from runner import RunnerError
from runner.execute import Executor
from runner.judging import Answer, Judge
from runner.schedule import before_long, block_of, earliest_start, pairs


class Checker(Protocol):
    def check(self, task: str, *, solution: bool) -> Check:
        """Runs a task's solution, or nothing, five times, and says if it is sound."""
        ...


class BlockRunner:
    def __init__(
        self,
        executor: Executor,
        judge: Judge,
        checker: Checker,
        now: Callable[[], datetime],
        random: Random,
    ) -> None:
        self.executor = executor
        self.judge = judge
        self.checker = checker
        self.now = now
        self.random = random

    def run(self) -> Answer:
        """Does one block, its checks too, and returns where the judge then stands.

        A block that was begun and left is gone on with. A new one begins only if it
        may begin now, and at most one in a call. The answer lists what was not done.
        """
        comparison = self.executor.stage.comparison
        journal = self.executor.journal
        state = self.judge.read_state()
        if state.number != comparison or state.last.ending is not Ending.OPEN:
            raise RunnerError(f"comparison {comparison} is not open")
        journal.recover(self.executor.gate.ledger)
        answer = self.judge.verdict()
        began_one = False
        while answer.verdict is Verdict.CONTINUE and answer.runs_to_do:
            block = max(block_of(run.run) for run in answer.runs_to_do)
            begun = journal.block_starts(comparison)
            if block not in begun:
                if began_one:
                    return answer
                self.begin(block, list(begun.values()))
            began_one = True
            kinds = parse_plan(self.judge.plan.read_text(encoding="utf-8")).tasks
            now = before_long(answer.runs_to_do, kinds)
            left = self.executor.do(pairs(now, self.random))
            stopped = self.executor.put_off or self.executor.halted is not None
            if left or self.executor.ungraded or stopped:
                return self.judge.verdict()
            answer = self.judge.verdict()
        if answer.tasks_to_check:
            for task in answer.tasks_to_check:
                self.judge.check(task, self.check(task))
            answer = self.judge.verdict()
        return answer

    def begin(self, block: int, earlier: list[datetime]) -> None:
        now = self.now()
        allowed = earliest_start(now, earlier)
        if allowed > now:
            raise RunnerError(f"block {block} may begin at {allowed.isoformat()}")
        self.executor.journal.begin_block(self.executor.stage.comparison, block, now)

    def check(self, task: str) -> Check:
        ends = self.executor.journal.ends(self.executor.stage.comparison)
        right = any(
            end is End.RIGHT for run_id, (end, _) in ends.items() if run_id.task == task
        )
        # All runs of the task ended alike: all right, or none.
        return self.checker.check(task, solution=not right)
