"""The records: one JSON object on each line, one line for each run. The runner writes.

    {"comparison": 1, "task": "mend-01", "agent": "adam", "run": 1, "try": 1,
     "version": "4f0c...", "model": "claude-haiku-5.5-20261007", "end": "right",
     "seconds": 412.5, "model_calls": 23, "cost_usd": 0.031}

- comparison: its number in the state, from 1.
- task: a name from the plan. agent: "adam" or "claude-code".
- run: from 1 to the runs of the last look. The same run of a task by the two agents is
  a pair, done together.
- try: from 1. A pair in which the place failed is done again by both agents, as the
  next try.
- version: the commit of Adam or the version of Claude Code. model: its exact name with
  the date. Both have to be those of the state.
- end: how the run ended, see End.
- seconds: from the instruction to the agent's last answer.
- model_calls: the calls the model's API answered. cost_usd: all of them by the one
  price table, whatever the end. One is 0 exactly when the other is.
- explain: optional and never read here, such as tokens and tool errors.
"""

from collections.abc import Iterable
from dataclasses import dataclass
from enum import StrEnum

from judge.fields import Fields
from judge.plan import Plan
from judge.rule import RULE
from judge.state import State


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

    @property
    def is_a_limit(self) -> bool:
        return self in (End.TIME_LIMIT, End.COST_LIMIT)

    @property
    def needs_the_model(self) -> bool:
        return self in (End.RIGHT, End.COST_LIMIT)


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


RECORD_FIELDS = frozenset(
    {
        "comparison",
        "task",
        "agent",
        "run",
        "try",
        "version",
        "model",
        "end",
        "seconds",
        "model_calls",
        "cost_usd",
        "explain",
    }
)


def parse_run_id(fields: Fields, plan: Plan) -> RunId:
    run_id = RunId(
        task=fields.text("task"),
        run=fields.count("run"),
        try_number=fields.count("try"),
        agent=fields.choice(Agent, fields.values.get("agent")),
    )
    if run_id.task not in plan.tasks:
        fields.refuse(f"task {run_id.task!r} is not in the plan")
    if run_id.run > RULE.looks[-1].runs:
        fields.refuse(f"run {run_id.run} is after the last look")
    return run_id


def parse_record(fields: Fields) -> Record:
    record = Record(
        end=fields.choice(End, fields.values.get("end")),
        seconds=fields.amount("seconds"),
        cost_usd=fields.amount("cost_usd"),
    )
    called = fields.count("model_calls", least=0) > 0
    if called != (record.cost_usd > 0):
        fields.refuse("model_calls and cost_usd do not agree on whether it was used")
    if record.end.needs_the_model and not called:
        fields.refuse(f"a run cannot end {record.end} without the model")
    if record.seconds == 0 and not record.end.is_of_the_place:
        fields.refuse("a run that counts took no time")
    return record


def parse_records(
    lines: Iterable[str], plan: Plan, state: State
) -> dict[RunId, Record]:
    versions = state.last.versions
    version_of = {Agent.ADAM: versions.adam, Agent.CLAUDE_CODE: versions.claude_code}
    records: dict[RunId, Record] = {}
    for number, line in enumerate(lines, start=1):
        fields = Fields.of_text(line, f"records line {number}", RECORD_FIELDS)
        if fields.count("comparison") != state.number:
            fields.refuse(f"not a run of comparison {state.number}")
        run_id = parse_run_id(fields, plan)
        if fields.text("version") != version_of[run_id.agent]:
            fields.refuse("not the version that the comparison began with")
        if fields.text("model") != versions.model:
            fields.refuse("not the model that the comparison began with")
        if run_id in records:
            fields.refuse("this run has a record already")
        records[run_id] = parse_record(fields)
    return records
