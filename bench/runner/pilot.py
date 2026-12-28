"""The pilot: each practice task once for each agent, and what it says about cost."""

from collections.abc import Mapping
from dataclasses import dataclass
from statistics import fmean, median

from judge.records import Agent, End, RunId
from judge.rule import Kind
from runner.execute import Executor
from runner.prices import Usd
from runner.schedule import pilot_order

# The pilot is no comparison: its records carry this number and no judge reads them.
PILOT = 0
TOTAL_LIMIT = Usd(2.0)
RUN_LIMIT = Usd(0.20)
LONG_RUN_LIMIT = Usd(0.50)
# The main run's limit of a run that is not long work, from the middle pilot cost.
LIMIT_TIMES = 10
FEWEST_RUNS, MOST_RUNS = 520, 960


def run_limit(kind: Kind) -> Usd:
    return LONG_RUN_LIMIT if kind is Kind.LONG else RUN_LIMIT


def to_do(executor: Executor, kinds: Mapping[str, Kind]) -> list[list[RunId]]:
    """The pairs still to run, in order. A failure of the place is run again."""
    executor.journal.recover(executor.gate.ledger)
    ends = executor.journal.ends(PILOT)
    agents = sorted(executor.stage.versions)
    found = []
    for number, name in enumerate(pilot_order(kinds)):
        pair = []
        # Each agent goes first in every other pair, so that neither always does.
        for agent in agents[:: -1 if number % 2 else 1]:
            tries = [run for run in ends if (run.task, run.agent) == (name, agent)]
            last = max(tries, key=lambda run: run.try_number, default=None)
            if last is None:
                pair.append(RunId(name, 1, 1, agent))
            elif ends[last][0].is_of_the_place:
                pair.append(RunId(name, 1, last.try_number + 1, agent))
        if pair:
            found.append(pair)
    return found


@dataclass(frozen=True)
class Summary:
    """What the pilot says. Costs are None without a run of Claude Code."""

    runs: int
    cut_off_by_a_limit: int
    spent_usd: float
    run_limit_usd: float | None
    bill_usd: tuple[float, float] | None
    # Runs the model was asked in and never answered; they are run again.
    runs_the_model_never_answered: int


def summary(
    ends: Mapping[RunId, tuple[End, float]], never_answered: int = 0
) -> Summary:
    counted = {run: end for run, end in ends.items() if not end[0].is_of_the_place}
    claude = [
        cost for run, (_, cost) in counted.items() if run.agent is Agent.CLAUDE_CODE
    ]
    mean = fmean(cost for _, cost in counted.values()) if counted else None
    return Summary(
        runs=len(counted),
        cut_off_by_a_limit=sum(end.is_a_limit for end, _ in counted.values()),
        spent_usd=sum(cost for _, cost in ends.values()),
        run_limit_usd=LIMIT_TIMES * median(claude) if claude else None,
        bill_usd=None if mean is None else (mean * FEWEST_RUNS, mean * MOST_RUNS),
        runs_the_model_never_answered=never_answered,
    )
