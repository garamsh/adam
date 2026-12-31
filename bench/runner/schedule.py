"""The order of the runs: pairs, blocks and when a block may begin, and the pilot."""

from collections.abc import Iterable, Mapping
from datetime import datetime, timedelta
from random import Random

from judge.records import RunId
from judge.rule import Kind

# A block is this many runs of each task by each agent.
RUNS_IN_A_BLOCK = 2
AFTER_THE_LAST_BLOCK = timedelta(hours=6)
APART_ON_THE_CLOCK = timedelta(hours=3)
DAY = timedelta(days=1)


def block_of(run: int) -> int:
    return (run + RUNS_IN_A_BLOCK - 1) // RUNS_IN_A_BLOCK


def apart(one: datetime, other: datetime) -> timedelta:
    """How far the clock times of two moments lie apart, the shorter way round."""
    difference = (one - other) % DAY
    return min(difference, DAY - difference)


def earliest_start(now: datetime, earlier: Iterable[datetime]) -> datetime:
    """The first moment from now on at which a block may begin."""
    before = list(earlier)
    moment = max([now, *(start + AFTER_THE_LAST_BLOCK for start in before)])
    while any(apart(moment, start) < APART_ON_THE_CLOCK for start in before):
        moment += timedelta(minutes=1)
    return moment


def pairs(runs: Iterable[RunId], random: Random) -> list[list[RunId]]:
    """The runs, the two agents of each run of a task together, in random order."""
    together: dict[tuple[str, int, int], list[RunId]] = {}
    for run_id in runs:
        key = (run_id.task, run_id.run, run_id.try_number)
        together.setdefault(key, []).append(run_id)
    grouped = list(together.values())
    random.shuffle(grouped)
    for group in grouped:
        random.shuffle(group)
    return grouped


def before_long(runs: list[RunId], tasks: Mapping[str, Kind]) -> list[RunId]:
    """The runs to do now: in the first block, long work waits for all the others.

    The judge is asked in between, and may find that there is no hope.
    """
    short = [run for run in runs if tasks[run.task] is not Kind.LONG]
    first = short and all(block_of(run.run) == 1 for run in runs)
    return short if first else runs


def pilot_order(tasks: Mapping[str, Kind]) -> list[str]:
    """One task of each kind first, then the rest."""
    first: dict[Kind, str] = {}
    for name in sorted(tasks):
        first.setdefault(tasks[name], name)
    leading = list(first.values())
    return leading + [name for name in sorted(tasks) if name not in leading]
