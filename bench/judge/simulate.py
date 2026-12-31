"""Simulates comparisons and judges them with the judge's own rule.

From bench/: python3 -m judge.simulate. Its assumptions and its output are in
docs/architecture/evidence/comparison-size.md.
"""

import argparse
import random
from collections import Counter
from collections.abc import Iterator
from concurrent.futures import ProcessPoolExecutor
from dataclasses import dataclass
from functools import lru_cache
from itertools import repeat
from math import inf

from judge.rule import (
    RULE,
    TASKS_OF_KIND,
    Kind,
    Look,
    Rule,
    TaskRuns,
    Verdict,
    decide,
    fails_before_long,
)

SEED = 20261227
COST_SPREAD_OF_TASKS, COST_SPREAD_OF_RUNS = 0.8, 0.35
MEAN_SECONDS = 600
RUNS_AT_ONCE = 4
CHUNK = 250


@dataclass(frozen=True)
class Design:
    rule: Rule
    tasks: int = 60
    runs_beside: int = 30


@dataclass(frozen=True)
class World:
    """How Adam truly is, and how far the two agents lie apart from task to task.

    missing is the share of the gap that comes from tasks Adam cannot do at all.
    claude_weight is small when a task is nearly always or nearly never done.
    block_spread is luck that meets all of Adam's runs in one block and no other's.
    """

    success: float = 0.0
    cost: float = 1.0
    weak_kind: Kind | None = None
    weak_success: float = -0.6
    missing: float = 0.0
    claude_mean: float = 0.75
    claude_weight: float = 2.0
    block_spread: float = 0.0
    success_spread: float = 0.1
    cost_spread: float = 0.2


def evenly(
    runs: tuple[int, ...], level: float, stops: tuple[tuple[float, float], ...]
) -> Rule:
    looks = tuple(
        Look(count, *stop)
        for count, stop in zip(runs, (*stops, (-inf, inf)), strict=True)
    )
    return Rule(looks, success_level=level, cost_level=0.4 * level)


DESIGNS = {
    # A cost level of one half puts the bound at the estimate, so it adds no rule.
    "before": Design(
        Rule((Look(8),), success_level=0.025, cost_level=0.5, corrects_skew=False),
        runs_beside=150,
    ),
    "chosen": Design(RULE),
    "without-stops": Design(
        Rule(
            tuple(Look(look.runs) for look in RULE.looks),
            RULE.success_level,
            RULE.cost_level,
        )
    ),
    "six-runs": Design(evenly((2, 4, 6), 0.0092, ((0.3, 1.8), (1.0, 1.4)))),
    "more-tasks": Design(
        evenly((1, 2, 3, 4), 0.0075, ((0.0, 2.0), (0.7, 1.6), (1.4, 1.3))), tasks=120
    ),
    "half": Design(evenly((2, 4), 0.0122, ((0.7, 1.2),))),
    "half-margin-12.5": Design(
        Rule(
            (Look(2, 0.7, 1.2), Look(4)),
            success_level=0.0122,
            cost_level=0.0049,
            margin=0.125,
        )
    ),
    "quarter": Design(evenly((2,), 0.021, ())),
    "quarter-margin-15": Design(
        Rule((Look(2),), success_level=0.021, cost_level=0.008, margin=0.15)
    ),
}

WORLDS = {
    "same": World(),
    "3 worse": World(success=-0.03),
    "5 worse": World(success=-0.05),
    "10 worse": World(success=-0.10),
    "12.5 worse": World(success=-0.125),
    "15 worse": World(success=-0.15),
    "cost 1.1": World(cost=1.1),
    "cost 1.2": World(cost=1.2),
    "40 worse in one kind": World(weak_kind=Kind.LONG, weak_success=-0.4),
    "60 worse in one kind": World(weak_kind=Kind.LONG),
    "10 worse, half missing": World(success=-0.10, missing=0.5),
    "10 worse, all missing": World(success=-0.10, missing=1.0),
    "10 worse, all missing, steady": World(
        success=-0.10, missing=1.0, claude_weight=0.2
    ),
    "10 worse, half missing, steady": World(
        success=-0.10, missing=0.5, claude_weight=0.2
    ),
    "10 worse, half missing, Claude at 90": World(
        success=-0.10, missing=0.5, claude_mean=0.90
    ),
    "same, steady": World(claude_weight=0.2),
    "10 worse, Claude at 90": World(success=-0.10, claude_mean=0.90),
    "10 worse, Claude at 92": World(success=-0.10, claude_mean=0.92),
    "10 worse, block luck 3": World(success=-0.10, block_spread=0.03),
    "10 worse, block luck 6": World(success=-0.10, block_spread=0.06),
    "same, wide": World(success_spread=0.2, cost_spread=0.4),
    "10 worse, wide": World(success=-0.10, success_spread=0.2, cost_spread=0.4),
    "cost 1.2, wide": World(cost=1.2, success_spread=0.2, cost_spread=0.4),
}


def claude_chance(rng: random.Random, mean: float, weight: float) -> float:
    return rng.betavariate(mean * weight, (1 - mean) * weight)


def cut(chance: float) -> float:
    return min(max(chance, 0.0), 1.0)


@lru_cache
def shift_for(success: float, spread: float, mean: float, weight: float) -> float:
    """Finds the shift that leaves the stated mean difference after a cut at 0 and 1."""
    rng = random.Random(SEED)
    sample = [
        (claude_chance(rng, mean, weight), rng.gauss(0, spread)) for _ in range(50_000)
    ]
    low, high = -1.0, 1.0
    for _ in range(16):
        middle = (low + high) / 2
        gap = sum(cut(p + part + middle) - p for p, part in sample) / len(sample)
        low, high = (middle, high) if gap < success else (low, middle)
    return (low + high) / 2


@dataclass(frozen=True)
class AgentOnTask:
    chance: float
    cost: float

    def run(self, rng: random.Random, luck: float) -> tuple[bool, float, float]:
        """Returns whether it was right, its cost and its seconds."""
        return (
            rng.random() < self.chance + luck,
            self.cost * rng.lognormvariate(0, COST_SPREAD_OF_RUNS),
            MEAN_SECONDS * rng.lognormvariate(0, COST_SPREAD_OF_RUNS),
        )


def draw_tasks(
    rng: random.Random, world: World, count: int
) -> Iterator[tuple[TaskRuns, AgentOnTask, AgentOnTask]]:
    mean, weight = world.claude_mean, world.claude_weight
    unable = -world.success * world.missing / mean
    for kind, share in TASKS_OF_KIND.items():
        success = (
            world.weak_success
            if kind is world.weak_kind
            else world.success * (1 - world.missing) / (1 - unable)
        )
        shift = shift_for(success, world.success_spread, mean, weight)
        for _ in range(share * count // 60):
            chance = claude_chance(rng, mean, weight)
            adam = cut(chance + rng.gauss(0, world.success_spread) + shift)
            if rng.random() < unable:
                adam = 0.0
            elif world.missing == 1:
                adam = chance
            cost = rng.lognormvariate(0, COST_SPREAD_OF_TASKS)
            ratio = world.cost * rng.lognormvariate(
                -(world.cost_spread**2) / 2, world.cost_spread
            )
            yield (
                TaskRuns(kind),
                AgentOnTask(adam, cost * ratio),
                AgentOnTask(chance, cost),
            )


@dataclass(frozen=True)
class Outcome:
    """How one comparison ended, and how without the check before long work.

    Both come from the same runs, so that the two differ by the check alone.
    """

    verdict: Verdict
    runs: int
    stopped_before_long: bool = False
    verdict_without: Verdict | None = None


def compare(rng: random.Random, design: Design, world: World, attempt: int) -> Outcome:
    """Says the verdict and the runs of each task and agent it took."""
    drawn = list(draw_tasks(rng, world, design.tasks))
    done = 0
    stopped = False
    for look in design.rule.looks:
        luck = rng.gauss(0, world.block_spread)
        for task, adam, claude in drawn:
            for _ in range(look.runs - done):
                task.adam.add(*adam.run(rng, luck))
                task.claude.add(*claude.run(rng, 0.0))
        done = look.runs
        tasks = [task for task, _, _ in drawn]
        if look is design.rule.looks[0]:
            stopped = fails_before_long(tasks, design.rule)
        verdict = decide(tasks, design.rule, look, attempt)
        if verdict is not Verdict.CONTINUE:
            if stopped:
                first = design.rule.looks[0].runs
                return Outcome(Verdict.FAIL, first, True, verdict)
            return Outcome(verdict, done, False, verdict)
    raise AssertionError("the last look decides")


def chunk(design: str, world: str, attempt: int, number: int) -> Counter[Outcome]:
    rng = random.Random(f"{SEED} {design} {world} {attempt} {number}")
    return Counter(
        compare(rng, DESIGNS[design], WORLDS[world], attempt) for _ in range(CHUNK)
    )


def row(design: str, world: str, attempt: int, outcomes: Counter[Outcome]) -> str:
    comparisons = outcomes.total()
    pair_runs = DESIGNS[design].tasks * 2
    long_runs = TASKS_OF_KIND[Kind.LONG] * DESIGNS[design].tasks // 60 * 2
    mean_runs, stopped, passed_without = 0.0, 0, 0
    of_verdict = Counter[Verdict]()
    ended_at = Counter[int]()
    for outcome, n in outcomes.items():
        spared = long_runs if outcome.stopped_before_long else 0
        mean_runs += (pair_runs - spared) * outcome.runs * n / comparisons
        stopped += outcome.stopped_before_long * n
        passed_without += (outcome.verdict_without is Verdict.PASS) * n
        of_verdict[outcome.verdict] += n
        ended_at[outcome.runs] += n
    ended = [
        f"{100 * ended_at[look.runs] / comparisons:.0f}%"
        for look in DESIGNS[design].rule.looks
    ]
    total = mean_runs + DESIGNS[design].runs_beside
    hours = total * MEAN_SECONDS / 3600 / RUNS_AT_ONCE
    cells = (
        design,
        world,
        str(attempt),
        f"{100 * of_verdict[Verdict.PASS] / comparisons:.2f}%",
        f"{100 * passed_without / comparisons:.2f}%",
        f"{100 * stopped / comparisons:.1f}%",
        f"{100 * of_verdict[Verdict.RERUN_TASKS] / comparisons:.1f}%",
        f"{mean_runs:.0f}",
        f"{hours:.0f} h",
        ", ".join(ended),
    )
    return f"| {' | '.join(cells)} |"


def main() -> None:
    parser = argparse.ArgumentParser(prog="judge.simulate", description=__doc__)
    parser.add_argument("--designs", nargs="+", choices=DESIGNS, default=list(DESIGNS))
    parser.add_argument("--worlds", nargs="+", choices=WORLDS, default=list(WORLDS))
    parser.add_argument("--attempts", nargs="+", type=int, default=[1])
    parser.add_argument("--comparisons", type=int, default=10_000)
    parser.add_argument("--jobs", type=int, default=2)
    arguments = parser.parse_args()
    chunks = range(arguments.comparisons // CHUNK)
    print(
        "| Design | Adam in truth | Attempt | Passes | Passes without the check before"
        " long work | Stopped there | Other tasks asked for | Mean runs | Time"
        " | Ends after |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|")
    with ProcessPoolExecutor(arguments.jobs) as pool:
        for design in arguments.designs:
            for world in arguments.worlds:
                for attempt in arguments.attempts:
                    results = pool.map(
                        chunk, repeat(design), repeat(world), repeat(attempt), chunks
                    )
                    outcomes = sum(results, Counter[Outcome]())
                    print(row(design, world, attempt, outcomes), flush=True)


if __name__ == "__main__":
    main()
