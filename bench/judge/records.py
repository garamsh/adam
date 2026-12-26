"""The two files the judge reads, parsed and checked.

The records file has one JSON object on each line, one line for each run:

    {"task": "mend-01", "agent": "adam", "run": 1, "try": 1, "end": "right",
     "seconds": 412.5, "cost_usd": 0.031}

- task: a name from the plan. agent: "adam" or "claude-code".
- run: from 1. The same run of a task by the two agents is a pair, done together.
- try: from 1. A pair in which the place failed is done again by both agents, as the
  next try.
- end: how the run ended, see End.
- seconds: from the instruction to the agent's last answer.
- cost_usd: every model call of the run by the one price table, whatever its end.
- explain: optional and never read here: tokens, model calls, versions.

The plan is one JSON object:

    {"attempt": 1, "stability_passed": true, "tasks": {"mend-01": "mend"}, "checks": {}}

- attempt: from 1, counted until a comparison is passed.
- stability_passed: every stability test passed on the compared commit of Adam.
- tasks: the kind of each scored task, see Kind.
- checks: "sound" or "broken" for each task that was checked again after the runs.
"""

import json
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from enum import StrEnum
from math import isfinite
from typing import NoReturn

from judge.rule import FEWEST_TASKS, Kind


class InputError(Exception):
    """A file that breaks its format. The command line reports it."""


class Agent(StrEnum):
    ADAM = "adam"
    CLAUDE_CODE = "claude-code"


class End(StrEnum):
    RIGHT = "right"
    WRONG = "wrong"
    TIME_LIMIT = "time-limit"
    COST_LIMIT = "cost-limit"
    CRASH = "crash"
    COMPUTER_FAILED = "computer-failed"
    MODEL_API_DOWN = "model-api-down"
    TESTS_NOT_RUN = "tests-not-run"

    @property
    def is_of_the_place(self) -> bool:
        return self in (End.COMPUTER_FAILED, End.MODEL_API_DOWN, End.TESTS_NOT_RUN)


class Check(StrEnum):
    SOUND = "sound"
    BROKEN = "broken"


@dataclass(frozen=True, order=True)
class RunId:
    task: str
    run: int
    try_number: int
    agent: Agent


@dataclass(frozen=True)
class Record:
    end: End
    seconds: float
    cost_usd: float


@dataclass(frozen=True)
class Plan:
    attempt: int
    stability_passed: bool
    tasks: Mapping[str, Kind]
    checks: Mapping[str, Check]


class Fields:
    """Reads the typed fields of one JSON object, and refuses any that is unknown."""

    def __init__(self, text: str, where: str, known: frozenset[str]) -> None:
        self.where = where
        try:
            value: object = json.loads(text)
        except json.JSONDecodeError as error:
            raise InputError(f"{where}: not JSON: {error}") from error
        if not isinstance(value, dict):
            self.refuse("not a JSON object")
        self.values: dict[str, object] = value
        if unknown := self.values.keys() - known:
            self.refuse(f"unknown fields {sorted(unknown)}")

    def refuse(self, reason: str) -> NoReturn:
        raise InputError(f"{self.where}: {reason}")

    def text(self, name: str) -> str:
        value = self.values.get(name)
        if not isinstance(value, str):
            self.refuse(f"{name} is not a text")
        return value

    def count(self, name: str) -> int:
        value = self.values.get(name)
        if not isinstance(value, int) or isinstance(value, bool) or value < 1:
            self.refuse(f"{name} is not a whole number from 1")
        return value

    def amount(self, name: str) -> float:
        value = self.values.get(name)
        if not isinstance(value, int | float) or isinstance(value, bool):
            self.refuse(f"{name} is not a number")
        if not isfinite(value) or value < 0:
            self.refuse(f"{name} is not a finite number from 0")
        return float(value)

    def flag(self, name: str) -> bool:
        value = self.values.get(name)
        if not isinstance(value, bool):
            self.refuse(f"{name} is not true or false")
        return value

    def choice[Choice: StrEnum](self, choices: type[Choice], value: object) -> Choice:
        for choice in choices:
            if choice.value == value:
                return choice
        self.refuse(f"{value!r} is none of {[choice.value for choice in choices]}")

    def choices[Choice: StrEnum](
        self, choices: type[Choice], name: str
    ) -> dict[str, Choice]:
        value = self.values.get(name)
        if not isinstance(value, dict):
            self.refuse(f"{name} is not an object")
        return {str(key): self.choice(choices, item) for key, item in value.items()}


PLAN_FIELDS = frozenset({"attempt", "stability_passed", "tasks", "checks"})
RECORD_FIELDS = frozenset(
    {"task", "agent", "run", "try", "end", "seconds", "cost_usd", "explain"}
)


def parse_plan(text: str) -> Plan:
    fields = Fields(text, "plan", PLAN_FIELDS)
    plan = Plan(
        attempt=fields.count("attempt"),
        stability_passed=fields.flag("stability_passed"),
        tasks=fields.choices(Kind, "tasks"),
        checks=fields.choices(Check, "checks"),
    )
    if unknown := plan.checks.keys() - plan.tasks.keys():
        fields.refuse(f"checks of unknown tasks {sorted(unknown)}")
    broken = sum(check is Check.BROKEN for check in plan.checks.values())
    if len(plan.tasks) - broken < FEWEST_TASKS:
        fields.refuse(f"fewer than {FEWEST_TASKS} tasks that are not broken")
    return plan


def parse_records(lines: Iterable[str], plan: Plan) -> dict[RunId, Record]:
    records: dict[RunId, Record] = {}
    for number, line in enumerate(lines, start=1):
        fields = Fields(line, f"records line {number}", RECORD_FIELDS)
        run_id = RunId(
            task=fields.text("task"),
            run=fields.count("run"),
            try_number=fields.count("try"),
            agent=fields.choice(Agent, fields.values.get("agent")),
        )
        if run_id.task not in plan.tasks:
            fields.refuse(f"task {run_id.task!r} is not in the plan")
        if run_id in records:
            fields.refuse("this run has a record already")
        records[run_id] = Record(
            end=fields.choice(End, fields.values.get("end")),
            seconds=fields.amount("seconds"),
            cost_usd=fields.amount("cost_usd"),
        )
        if records[run_id].seconds == 0 and not records[run_id].end.is_of_the_place:
            fields.refuse("a run that counts took no time")
    return records
