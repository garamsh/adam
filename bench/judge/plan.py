"""The plan: the scored tasks. A person writes it once, in the commit that fixes all.

One JSON object with the kind of each task, see Kind:

    {"tasks": {"mend-01": "mend", "mend-02": "mend"}}
"""

import json
from collections import Counter
from collections.abc import Mapping
from dataclasses import dataclass
from hashlib import sha256

from judge.fields import Fields
from judge.rule import TASKS_OF_KIND, Kind


@dataclass(frozen=True)
class Plan:
    """The digest is of the tasks and not of how the file spells them."""

    tasks: Mapping[str, Kind]
    digest: str


def parse_plan(text: str) -> Plan:
    fields = Fields.of_text(text, "plan", frozenset({"tasks"}))
    tasks = fields.choices(Kind, "tasks")
    if Counter(tasks.values()) != Counter(TASKS_OF_KIND):
        wanted = {kind.value: count for kind, count in TASKS_OF_KIND.items()}
        fields.refuse(f"the tasks of each kind are not {wanted}")
    content = json.dumps(tasks, sort_keys=True)
    return Plan(tasks, sha256(content.encode()).hexdigest())
