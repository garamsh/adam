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

from judge.rule import RULE, AgentRuns, Kind, Look, Rule, TaskRuns, Verdict, decide

SEED = 20261227
SHARE_OF_KINDS = {
    Kind.MEND: 10,
    Kind.FEATURE: 10,
    Kind.COMMAND_LINE: 15,
    Kind.MANY_FILES: 5,
    Kind.DOCUMENTS: 5,
    Kind.LONG: 5,
    Kind.RESUMED: 5,
    Kind.TOOL_SERVER: 5,
}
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
    """How Adam truly is, and how far the two agents lie apart from task to task."""

    success: float = 0.0
    cost: float = 1.0
    weak_kind: Kind | None = None
    success_spread: float = 0.1
    cost_spread: float = 0.2


def evenly(
    runs: tuple[int, ...], level: float, stops: tuple[tuple[float, float], ...]
) -> Rule:
    looks = tuple(
        Look(count, *stop)
        for count, stop in zip(runs, (*stops, (-inf, inf)), strict=True)
    )
    return Rule(looks, success_level=level, cost_level=level / 3)


DESIGNS = {
    # A cost level of one half puts the bound at the estimate, so it adds no rule.
    "before": Design(
        Rule((Look(8),), success_level=0.025, cost_level=0.5), runs_beside=150
    ),
    "chosen": Design(RULE),
    "without-stops": Design(evenly((2, 4, 6, 8), 0.009, ((-inf, inf),) * 3)),
    "six-runs": Design(evenly((2, 4, 6), 0.011, ((0.3, 1.8), (1.0, 1.4)))),
    "more-tasks": Design(
        evenly((1, 2, 3, 4), 0.009, ((0.0, 2.0), (0.7, 1.6), (1.4, 1.3))), tasks=120
    ),
    "half": Design(evenly((2, 4), 0.0147, ((0.7, 1.2),))),
    "half-margin-12.5": Design(
        Rule(
            (Look(2, 0.7, 1.2), Look(4)),
            success_level=0.0147,
            cost_level=0.0049,
            margin=0.125,
        )
    ),
    "quarter": Design(evenly((2,), 0.025, ())),
    "quarter-margin-15": Design(
        Rule((Look(2),), success_level=0.025, cost_level=0.025 / 3, margin=0.15)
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
    "60 worse in one kind": World(weak_kind=Kind.LONG),
    "same, wide": World(success_spread=0.2, cost_spread=0.4),
    "10 worse, wide": World(success=-0.10, success_spread=0.2, cost_spread=0.4),
    "cost 1.2, wide": World(cost=1.2, success_spread=0.2, cost_spread=0.4),
}


def claude_chance(rng: random.Random) -> float:
    return rng.betavariate(1.5, 0.5)


def cut(chance: float) -> float:
    return min(max(chance, 0.0), 1.0)


@lru_cache
def shift_for(success: float, spread: float) -> float:
    """Finds the shift that leaves the stated mean difference after a cut at 0 and 1."""
    rng = random.Random(SEED)
    sample = [(claude_chance(rng), rng.gauss(0, spread)) for _ in range(50_000)]
    low, high = -1.0, 1.0
    for _ in range(16):
        middle = (low + high) / 2
        mean = sum(cut(p + part + middle) - p for p, part in sample) / len(sample)
        low, high = (middle, high) if mean < success else (low, middle)
    return (low + high) / 2


@dataclass(frozen=True)
class AgentOnTask:
    chance: float
    cost: float

    def run(self, rng: random.Random, runs: AgentRuns) -> None:
        runs.add(
            rng.random() < self.chance,
            self.cost * rng.lognormvariate(0, COST_SPREAD_OF_RUNS),
            MEAN_SECONDS * rng.lognormvariate(0, COST_SPREAD_OF_RUNS),
        )


def draw_tasks(
    rng: random.Random, world: World, count: int
) -> Iterator[tuple[TaskRuns, AgentOnTask, AgentOnTask]]:
    for kind, share in SHARE_OF_KINDS.items():
        success = -0.6 if kind is world.weak_kind else world.success
        shift = shift_for(success, world.success_spread)
        for _ in range(share * count // 60):
            chance = claude_chance(rng)
            cost = rng.lognormvariate(0, COST_SPREAD_OF_TASKS)
            ratio = world.cost * rng.lognormvariate(
                -(world.cost_spread**2) / 2, world.cost_spread
            )
            yield (
                TaskRuns(kind),
                AgentOnTask(
                    cut(chance + rng.gauss(0, world.success_spread) + shift),
                    cost * ratio,
                ),
                AgentOnTask(chance, cost),
            )


def compare(
    rng: random.Random, design: Design, world: World, attempt: int
) -> tuple[Verdict, int]:
    """Returns the verdict and the runs of each task and agent it took."""
    drawn = list(draw_tasks(rng, world, design.tasks))
    done = 0
    for look in design.rule.looks:
        for task, adam, claude in drawn:
            for _ in range(look.runs - done):
                adam.run(rng, task.adam)
                claude.run(rng, task.claude)
        done = look.runs
        verdict = decide([task for task, _, _ in drawn], design.rule, look, attempt)
        if verdict is not Verdict.CONTINUE:
            return verdict, done
    raise AssertionError("the last look decides")


def chunk(
    design: str, world: str, attempt: int, number: int
) -> Counter[tuple[Verdict, int]]:
    rng = random.Random(f"{SEED} {design} {world} {attempt} {number}")
    return Counter(
        compare(rng, DESIGNS[design], WORLDS[world], attempt) for _ in range(CHUNK)
    )


def row(
    design: str, world: str, attempt: int, outcomes: Counter[tuple[Verdict, int]]
) -> str:
    comparisons = outcomes.total()
    pair_runs = DESIGNS[design].tasks * 2
    mean_runs = (
        sum(pair_runs * runs * n for (_, runs), n in outcomes.items()) / comparisons
    )
    passed = sum(n for (verdict, _), n in outcomes.items() if verdict is Verdict.PASS)
    ended_at = Counter[int]()
    for (_, runs), n in outcomes.items():
        ended_at[runs] += n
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
        f"{100 * passed / comparisons:.2f}%",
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
        "| Design | Adam in truth | Attempt | Passes | Mean runs | Time | Ends after |"
    )
    print("|---|---|---|---|---|---|---|")
    with ProcessPoolExecutor(arguments.jobs) as pool:
        for design in arguments.designs:
            for world in arguments.worlds:
                for attempt in arguments.attempts:
                    results = pool.map(
                        chunk, repeat(design), repeat(world), repeat(attempt), chunks
                    )
                    outcomes = sum(results, Counter[tuple[Verdict, int]]())
                    print(row(design, world, attempt, outcomes), flush=True)


if __name__ == "__main__":
    main()
