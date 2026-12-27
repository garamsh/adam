"""The plan: the scored tasks. A person writes it once, in the commit that fixes all.

One JSON object with the kind of each task, see Kind:

    {"tasks": {"mend-01": "mend", "mend-02": "mend"}}
"""

from collections import Counter
from collections.abc import Mapping
from dataclasses import dataclass
from hashlib import sha256

from judge.fields import Fields
from judge.rule import TASKS_OF_KIND, Kind


@dataclass(frozen=True)
class Plan:
    tasks: Mapping[str, Kind]
    digest: str


def parse_plan(text: str) -> Plan:
    fields = Fields.of_text(text, "plan", frozenset({"tasks"}))
    tasks = fields.choices(Kind, "tasks")
    if Counter(tasks.values()) != Counter(TASKS_OF_KIND):
        wanted = {kind.value: count for kind, count in TASKS_OF_KIND.items()}
        fields.refuse(f"the tasks of each kind are not {wanted}")
    return Plan(tasks, sha256(text.encode()).hexdigest())
