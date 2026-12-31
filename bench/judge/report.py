"""Judges the records so far: pass, fail, continue or rerun."""

from collections.abc import Mapping
from dataclasses import dataclass, field, replace

from judge.fields import InputError
from judge.plan import Plan
from judge.records import Agent, End, Record, RunId
from judge.rule import (
    FEWEST_TASKS,
    PLACE_FAILURE_LIMIT,
    RULE,
    Kind,
    Look,
    Measures,
    Rule,
    TaskRuns,
    Verdict,
    broken_rules,
    cost_bound,
    decide,
    fails_before_long,
    measure,
    success_score,
    success_score_needed,
)
from judge.state import Check, State


@dataclass(frozen=True)
class Result:
    """The numbers at the look that decided."""

    look: int
    attempt: int
    measures: Measures
    success_score: float
    success_score_needed: float
    cost_bound: float
    broken_rules: list[str]


@dataclass(frozen=True)
class Report:
    """A verdict and what to do next.

    No numbers go with continue or a rerun, so that nobody acts on them between looks.
    """

    verdict: Verdict
    reason: str
    runs_to_do: list[RunId] = field(default_factory=list)
    tasks_to_check: list[str] = field(default_factory=list)
    runs_not_counted: int = 0
    all_tasks: Result | None = None
    without_broken_tasks: Result | None = None


def pair_of(
    records: Mapping[RunId, Record], task: str, run: int
) -> tuple[Record, Record] | list[RunId]:
    """Returns the pair that counts, Adam's first, or the runs still to do for it."""
    number = 1
    while True:
        ids = [RunId(task, run, number, agent) for agent in Agent]
        missing = [run_id for run_id in ids if run_id not in records]
        failed = any(records[i].end.is_of_the_place for i in ids if i in records)
        if missing or not failed:
            later = [
                i
                for i in records
                if (i.task, i.run) == (task, run) and i.try_number > number
            ]
            if later:
                raise InputError(
                    f"{task} run {run}: try {number + 1} without a failure of the place"
                )
        if missing:
            return missing
        if not failed:
            return records[ids[0]], records[ids[1]]
        number += 1


def place_failed_too_often(
    records: Mapping[RunId, Record], plan: Plan, look: Look
) -> bool:
    failures = sum(
        record.end.is_of_the_place
        for run_id, record in records.items()
        if run_id.run <= look.runs
    )
    return failures > PLACE_FAILURE_LIMIT * len(plan.tasks) * look.runs * len(Agent)


def result_of(
    tasks: Mapping[str, TaskRuns], rule: Rule, look: Look, attempt: int
) -> Result:
    measures = measure(list(tasks.values()), look.runs)
    return Result(
        look=rule.looks.index(look) + 1,
        attempt=attempt,
        measures=measures,
        success_score=success_score(measures, rule),
        success_score_needed=success_score_needed(measures, rule, attempt),
        cost_bound=cost_bound(measures, rule, attempt),
        broken_rules=broken_rules(measures, rule, attempt),
    )


def add_pairs(
    tasks: Mapping[str, TaskRuns], records: Mapping[RunId, Record], runs: range
) -> list[RunId]:
    """Adds these runs to the tasks and returns the ones still to do."""
    to_do: list[RunId] = []
    for name, task in tasks.items():
        for run in runs:
            pair = pair_of(records, name, run)
            if isinstance(pair, list):
                to_do += pair
                continue
            for agent_runs, record in zip((task.adam, task.claude), pair, strict=True):
                agent_runs.add(
                    record.end is End.RIGHT,
                    record.cost_usd,
                    record.seconds,
                    limited=record.end.is_a_limit,
                )
    return sorted(to_do)


def tasks_to_check(
    tasks: Mapping[str, TaskRuns], state: State, look: Look
) -> list[str]:
    """Right and wrong runs of one task show that its tests can pass and can fail."""
    all_alike = (0, look.runs * len(Agent))
    return [
        name
        for name, task in tasks.items()
        if task.adam.right + task.claude.right in all_alike
        and name not in state.last.checks
    ]


def confirm_pass(
    tasks: Mapping[str, TaskRuns], state: State, rule: Rule, look: Look
) -> Report | None:
    """Returns nothing when only the broken tasks made it a pass and a look is left."""
    if unchecked := tasks_to_check(tasks, state, look):
        reason = "check these tasks again"
        return Report(Verdict.CONTINUE, reason, tasks_to_check=unchecked)
    checks = state.last.checks
    sound = {
        name: task
        for name, task in tasks.items()
        if checks.get(name) is not Check.BROKEN
    }
    whole = result_of(tasks, rule, look, state.attempt)
    rest = None
    if len(sound) >= FEWEST_TASKS:
        rest = result_of(sound, rule, look, state.attempt)
        if not rest.broken_rules:
            return Report(Verdict.PASS, "the rule is passed", [], [], 0, whole, rest)
    if look is rule.looks[-1]:
        reason = "the rule is not passed without the broken tasks"
        return Report(Verdict.FAIL, reason, [], [], 0, whole, rest)
    return None


def fails_without_long_work(
    plan: Plan, records: Mapping[RunId, Record], rule: Rule
) -> bool:
    """Asks the rule once all but the long work of the first block is done."""
    if rule.before_long is None:
        return False
    tasks = {
        name: TaskRuns(kind)
        for name, kind in plan.tasks.items()
        if kind is not Kind.LONG
    }
    to_do = add_pairs(tasks, records, range(1, rule.before_long.runs + 1))
    return not to_do and fails_before_long(list(tasks.values()), rule)


def judge_looks(
    plan: Plan, state: State, records: Mapping[RunId, Record], rule: Rule
) -> tuple[Report, Look]:
    """Starts at the first look, so runs after the deciding one do not count."""
    tasks = {name: TaskRuns(kind) for name, kind in plan.tasks.items()}
    done = 0
    for look in rule.looks:
        if place_failed_too_often(records, plan, look):
            reason = "the place failed too often: do all runs again"
            return Report(Verdict.RERUN_PLACE, reason), look
        if look is rule.looks[0] and fails_without_long_work(plan, records, rule):
            reason = "there is no hope, as the runs before the long work show"
            return Report(Verdict.FAIL, reason), look
        if to_do := add_pairs(tasks, records, range(done + 1, look.runs + 1)):
            reason = f"each task needs {look.runs} runs of each agent"
            return Report(Verdict.CONTINUE, reason, to_do), look
        done = look.runs
        verdict = decide(list(tasks.values()), rule, look, state.attempt)
        if verdict is Verdict.RERUN_TASKS:
            reason = "too easy or too hard for Claude Code: change the tasks"
            return Report(verdict, reason), look
        if verdict is Verdict.FAIL:
            whole = result_of(tasks, rule, look, state.attempt)
            return Report(verdict, "the rule is not passed", all_tasks=whole), look
        if verdict is Verdict.PASS and (
            report := confirm_pass(tasks, state, rule, look)
        ):
            return report, look
    raise AssertionError("the last look decides")


def judge(
    plan: Plan, state: State, records: Mapping[RunId, Record], rule: Rule = RULE
) -> Report:
    if state.last.plan != plan.digest:
        raise InputError("the plan is not the one that the comparison began with")
    report, look = judge_looks(plan, state, records, rule)
    beyond = sum(run_id.run > look.runs for run_id in records)
    return replace(report, runs_not_counted=beyond)
