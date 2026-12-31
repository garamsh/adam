"""The numbers of the rule, and the decision after a block of runs."""

from collections import Counter
from collections.abc import Sequence
from dataclasses import dataclass, field
from enum import StrEnum
from math import exp, inf, log, sqrt
from statistics import NormalDist, median


class Kind(StrEnum):
    MEND = "mend"
    FEATURE = "feature"
    COMMAND_LINE = "command-line"
    MANY_FILES = "many-files"
    DOCUMENTS = "documents"
    LONG = "long"
    RESUMED = "resumed"
    TOOL_SERVER = "tool-server"


TASKS_OF_KIND = {
    Kind.MEND: 10,
    Kind.FEATURE: 10,
    Kind.COMMAND_LINE: 15,
    Kind.MANY_FILES: 5,
    Kind.DOCUMENTS: 5,
    Kind.LONG: 5,
    Kind.RESUMED: 5,
    Kind.TOOL_SERVER: 5,
}


class Verdict(StrEnum):
    PASS = "pass"
    FAIL = "fail"
    CONTINUE = "continue"
    RERUN_PLACE = "rerun-place"
    RERUN_TASKS = "rerun-tasks"


@dataclass(frozen=True)
class Look:
    """A moment at which the rule is applied: every task has this many runs of an agent.

    The stops are in standard errors and end a hopeless comparison early. The last look
    has none, since what does not pass there has failed.
    """

    runs: int
    success_stop: float = -inf
    cost_stop: float = inf


@dataclass(frozen=True)
class Rule:
    """The levels are one-sided and hold at each look of the first attempt."""

    looks: tuple[Look, ...]
    success_level: float
    cost_level: float
    # Within the first block, once its runs of all but long work are done.
    before_long: Look | None = None
    margin: float = 0.10
    corrects_skew: bool = True


RULE = Rule(
    looks=(Look(2, 0.0, 2.0), Look(4, 0.7, 1.6), Look(6, 1.4, 1.3), Look(8)),
    success_level=0.0075,
    cost_level=0.003,
    before_long=Look(2, 0.0, 1.0),
)

MOST_ATTEMPTS = 2
KIND_LIMIT_PERCENT = 30
LIMITED_PERCENT = 50
COST_LIMIT = 1.10
COST_BOUND = 1.20
RATIO_FLOOR, RATIO_CEILING = 0.25, 4.0
CLAUDE_RATE_LOW, CLAUDE_RATE_HIGH = 0.50, 0.90
PLACE_FAILURE_LIMIT = 0.05
FEWEST_TASKS = 40


@dataclass
class AgentRuns:
    """What one agent's counted runs of one task add up to."""

    right: int = 0
    cost: float = 0.0
    seconds: list[float] = field(default_factory=list)
    limited: int = 0

    def add(
        self, right: bool, cost: float, seconds: float, limited: bool = False
    ) -> None:
        self.right += right
        self.limited += limited
        self.cost += cost
        self.seconds.append(seconds)


@dataclass(frozen=True)
class TaskRuns:
    kind: Kind
    adam: AgentRuns = field(default_factory=AgentRuns)
    claude: AgentRuns = field(default_factory=AgentRuns)


@dataclass(frozen=True)
class Measures:
    """Success is Adam's rate less Claude Code's; cost and time are ratios.

    The times are reported for reference and no part of the rule reads them: the runs
    are timed on a machine that does other work too. Each agent's seconds are the middle
    of its tasks' middle times.
    """

    tasks: int
    success: float
    success_error: float
    success_skew: float
    percent_behind: dict[Kind, float]
    percent_limited: dict[Kind, float]
    log_cost: float
    log_cost_error: float
    cost_for_each_done: float | None
    time: float
    adam_seconds: float
    claude_seconds: float

    @property
    def cost(self) -> float:
        return exp(self.log_cost)


def t_quantile(probability: float, degrees: int) -> float:
    """Student's t by the Cornish-Fisher expansion, good to 0.001 from 39 degrees on."""
    z = NormalDist().inv_cdf(probability)
    return (
        z
        + (z**3 + z) / (4 * degrees)
        + (5 * z**5 + 16 * z**3 + 3 * z) / (96 * degrees**2)
        + (3 * z**7 + 19 * z**5 + 17 * z**3 - 15 * z) / (384 * degrees**3)
    )


def mean_and_error(values: Sequence[float]) -> tuple[float, float]:
    count = len(values)
    mean = sum(values) / count
    return mean, sqrt(
        sum((value - mean) ** 2 for value in values) / (count - 1) / count
    )


def skewness(values: Sequence[float]) -> float:
    count = len(values)
    mean = sum(values) / count
    square = sum((value - mean) ** 2 for value in values) / (count - 1)
    if square == 0:
        return 0.0
    return sum((value - mean) ** 3 for value in values) / count / sqrt(square) ** 3


def log_cost_ratio(task: TaskRuns) -> float:
    """An agent that spent nothing on a task by its own fault makes the ratio 1."""
    if task.adam.cost == 0 or task.claude.cost == 0:
        return 0.0
    return log(min(max(task.adam.cost / task.claude.cost, RATIO_FLOOR), RATIO_CEILING))


def cost_for_each_done(tasks: Sequence[TaskRuns]) -> float | None:
    """There is none when Adam did no task or Claude Code spent nothing."""
    adam_right = sum(task.adam.right for task in tasks)
    claude_right = sum(task.claude.right for task in tasks)
    claude_cost = sum(task.claude.cost for task in tasks)
    if adam_right == 0 or claude_cost == 0:
        return None
    return (
        sum(task.adam.cost for task in tasks)
        * claude_right
        / (claude_cost * adam_right)
    )


def measure(tasks: Sequence[TaskRuns], runs: int) -> Measures:
    behind = Counter[Kind]()
    limited = Counter[Kind]()
    of_kind = Counter[Kind]()
    for task in tasks:
        behind[task.kind] += task.claude.right - task.adam.right
        limited[task.kind] += task.claude.limited + task.adam.limited
        of_kind[task.kind] += runs
    differences = [(t.adam.right - t.claude.right) / runs for t in tasks]
    success, success_error = mean_and_error(differences)
    log_cost, log_cost_error = mean_and_error([log_cost_ratio(task) for task in tasks])
    return Measures(
        tasks=len(tasks),
        success=success,
        success_error=success_error,
        success_skew=skewness(differences),
        percent_behind={kind: 100 * behind[kind] / of_kind[kind] for kind in of_kind},
        percent_limited={kind: 50 * limited[kind] / of_kind[kind] for kind in of_kind},
        log_cost=log_cost,
        log_cost_error=log_cost_error,
        cost_for_each_done=cost_for_each_done(tasks),
        time=median(median(t.adam.seconds) / median(t.claude.seconds) for t in tasks),
        adam_seconds=median(median(task.adam.seconds) for task in tasks),
        claude_seconds=median(median(task.claude.seconds) for task in tasks),
    )


def level_at(first_level: float, attempt: int) -> float:
    """Halves the level with each attempt, so that a second try adds less chance."""
    return first_level * 0.5 ** (attempt - 1)


def success_score(measures: Measures, rule: Rule) -> float:
    """How many standard errors the success lies above the margin.

    When a few tasks are lost whole, the differences lean to one side and Student's t
    passes too often. Hall's transformation (1992) corrects for that lean. Only a lean
    that would make a pass easier is corrected.
    """
    above = measures.success + rule.margin
    if measures.success_error == 0:
        return inf if above > 0 else -inf
    t = above / measures.success_error
    if not rule.corrects_skew:
        return t
    skew = min(measures.success_skew, 0.0)
    return (
        t
        + skew * (1 + 2 * t**2) / (6 * sqrt(measures.tasks))
        + skew**2 * t**3 / (27 * measures.tasks)
    )


def success_score_needed(measures: Measures, rule: Rule, attempt: int) -> float:
    return t_quantile(1 - level_at(rule.success_level, attempt), measures.tasks - 1)


def cost_bound(measures: Measures, rule: Rule, attempt: int) -> float:
    level = level_at(rule.cost_level, attempt)
    return exp(
        measures.log_cost
        + t_quantile(1 - level, measures.tasks - 1) * measures.log_cost_error
    )


def broken_rules(measures: Measures, rule: Rule, attempt: int) -> list[str]:
    """Names the parts of the rule that do not hold."""
    holds = {
        "success": success_score(measures, rule)
        > success_score_needed(measures, rule, attempt),
        "kinds": max(measures.percent_behind.values()) <= KIND_LIMIT_PERCENT,
        "limits": max(measures.percent_limited.values()) < LIMITED_PERCENT,
        "cost over all tasks": measures.cost <= COST_LIMIT,
        "bound of the cost": cost_bound(measures, rule, attempt) < COST_BOUND,
        "cost for each task done": measures.cost_for_each_done is not None
        and measures.cost_for_each_done <= COST_LIMIT,
    }
    return [name for name, held in holds.items() if not held]


def hopeless(measures: Measures, rule: Rule, look: Look) -> bool:
    return (
        measures.success + rule.margin < look.success_stop * measures.success_error
        or measures.log_cost - log(COST_LIMIT)
        > look.cost_stop * measures.log_cost_error
    )


def claude_can_tell(tasks: Sequence[TaskRuns], runs: int) -> bool:
    """Whether the tasks are neither too easy nor too hard to tell two agents apart."""
    rate = sum(task.claude.right for task in tasks) / (len(tasks) * runs)
    return CLAUDE_RATE_LOW <= rate <= CLAUDE_RATE_HIGH


def fails_before_long(tasks: Sequence[TaskRuns], rule: Rule) -> bool:
    """Whether the runs of all but long work show already that there is no hope.

    It never passes and never asks for other tasks: where those runs are too easy or
    too hard, the first look says what to do.
    """
    look = rule.before_long
    if look is None:
        return False
    short = [task for task in tasks if task.kind is not Kind.LONG]
    return claude_can_tell(short, look.runs) and hopeless(
        measure(short, look.runs), rule, look
    )


def decide(
    tasks: Sequence[TaskRuns], rule: Rule, look: Look, attempt: int = 1
) -> Verdict:
    """Applies the rule at one look, to tasks that all have the runs it asks for."""
    if look is rule.looks[0] and not claude_can_tell(tasks, look.runs):
        return Verdict.RERUN_TASKS
    measures = measure(tasks, look.runs)
    if not broken_rules(measures, rule, attempt):
        return Verdict.PASS
    if look is rule.looks[-1] or hopeless(measures, rule, look):
        return Verdict.FAIL
    return Verdict.CONTINUE
