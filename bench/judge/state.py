"""The state: every comparison begun so far. Only the judge's commands write it.

It counts the attempts and allows two. A comparison is an attempt from its first run on.
Two ends are no attempt: the place failed too often, and, once, the tasks were too easy
or too hard.
"""

import json
import re
from collections.abc import Mapping
from dataclasses import asdict, dataclass, field, replace
from enum import StrEnum

from judge.fields import Fields, InputError
from judge.rule import MOST_ATTEMPTS, Verdict


class Check(StrEnum):
    SOUND = "sound"
    BROKEN = "broken"


class Ending(StrEnum):
    OPEN = "open"
    PASS = "pass"
    FAIL = "fail"
    RERUN_PLACE = "rerun-place"
    RERUN_TASKS = "rerun-tasks"
    ABANDONED = "abandoned"


@dataclass(frozen=True)
class Versions:
    """What is compared: a commit of Adam, a version of Claude Code, an exact model."""

    adam: str
    claude_code: str
    model: str


@dataclass(frozen=True)
class Comparison:
    versions: Versions
    plan: str
    ending: Ending = Ending.OPEN
    checks: Mapping[str, Check] = field(default_factory=dict)


@dataclass(frozen=True)
class State:
    comparisons: tuple[Comparison, ...] = ()

    @property
    def number(self) -> int:
        return len(self.comparisons)

    @property
    def last(self) -> Comparison:
        if not self.comparisons:
            raise InputError("no comparison was started")
        return self.comparisons[-1]

    @property
    def attempt(self) -> int:
        """Counts the attempts since the last pass, the last comparison included."""
        attempts, changes_of_tasks = 1, 0
        for comparison in self.comparisons[:-1]:
            match comparison.ending:
                case Ending.PASS:
                    attempts, changes_of_tasks = 1, 0
                case Ending.FAIL | Ending.ABANDONED:
                    attempts += 1
                case Ending.RERUN_TASKS:
                    attempts += changes_of_tasks > 0
                    changes_of_tasks += 1
                case Ending.RERUN_PLACE | Ending.OPEN:
                    pass
        return attempts

    def with_last(self, last: Comparison) -> "State":
        return State((*self.comparisons[:-1], last))


def start(state: State, versions: Versions, plan: str) -> State:
    """Begins a comparison, right before its first run."""
    if not re.fullmatch("[0-9a-f]{40}", versions.adam):
        raise InputError("the commit of Adam is not a full name of 40 digits")
    for earlier in state.comparisons:
        if earlier.ending is Ending.OPEN:
            raise InputError("a comparison is open: go on with it or abandon it")
        if (
            earlier.ending in (Ending.FAIL, Ending.ABANDONED)
            and earlier.versions.adam == versions.adam
        ):
            raise InputError("this commit of Adam was compared and did not pass")
        if earlier.ending is Ending.RERUN_TASKS and earlier.plan == plan:
            raise InputError("these tasks were too easy or too hard: change them")
    begun = State((*state.comparisons, Comparison(versions, plan)))
    if begun.attempt > MOST_ATTEMPTS:
        raise InputError(
            f"{MOST_ATTEMPTS} attempts did not pass: going on needs a new design"
            " and a decision of the owner"
        )
    return begun


def abandon(state: State) -> State:
    if state.last.ending is not Ending.OPEN:
        raise InputError("the last comparison has ended")
    return state.with_last(replace(state.last, ending=Ending.ABANDONED))


def add_check(state: State, task: str, check: Check) -> State:
    return state.with_last(
        replace(state.last, checks={**state.last.checks, task: check})
    )


def settle(state: State, verdict: Verdict) -> State:
    """Writes the end of the last comparison, which nothing changes afterwards."""
    ending = Ending.OPEN if verdict is Verdict.CONTINUE else Ending(verdict.value)
    if state.last.ending not in (Ending.OPEN, ending):
        raise InputError(
            f"the comparison ended with {state.last.ending}, now it would be {verdict}"
        )
    return state.with_last(replace(state.last, ending=ending))


def parse_state(text: str) -> State:
    fields = Fields.of_text(text, "state", frozenset({"comparisons"}))
    return State(
        tuple(
            parse_comparison(item, f"state, comparison {number}")
            for number, item in enumerate(fields.items("comparisons"), start=1)
        )
    )


def parse_comparison(value: object, where: str) -> Comparison:
    known = frozenset({"versions", "plan", "ending", "checks"})
    fields = Fields(value, where, known)
    versions = Fields(
        fields.values.get("versions"),
        where,
        frozenset({"adam", "claude_code", "model"}),
    )
    return Comparison(
        versions=Versions(
            versions.text("adam"), versions.text("claude_code"), versions.text("model")
        ),
        plan=fields.text("plan"),
        ending=fields.choice(Ending, fields.values.get("ending")),
        checks=fields.choices(Check, "checks"),
    )


def format_state(state: State) -> str:
    return json.dumps(asdict(state), indent=2) + "\n"
