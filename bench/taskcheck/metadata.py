"""What every task folder has to say about itself."""

import tomllib
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path

from judge.rule import Kind
from taskcheck import CheckError

LANGUAGES = frozenset({"go", "python", "typescript", "rust", "shell"})
LICENCE_FILES = ("LICENSE", "LICENSE.txt", "COPYING")
TIME_LIMIT = 3600
LONG_TIME_LIMIT = 7200
WRONG_SOLUTIONS = 2
# Harbor's network modes that let a task reach nothing but the hosts it names.
CLOSED = ("no-network", "allowlist")


@dataclass(frozen=True)
class Task:
    kind: Kind
    language: str


def wrong_solutions(folder: Path) -> list[Path]:
    """The folders under wrong/, each a solution that has to fail."""
    return sorted(script.parent for script in folder.glob("wrong/*/solve.sh"))


def read_task(folder: Path) -> Task:
    """Reads task.toml of a folder and refuses one that lacks what the design asks."""

    def refuse(why: str) -> CheckError:
        return CheckError(f"{folder.name}: {why}")

    with (folder / "task.toml").open("rb") as file:
        config = tomllib.load(file)
    metadata = config.get("metadata")
    agent = config.get("agent")
    if not isinstance(metadata, Mapping) or not isinstance(agent, Mapping):
        raise refuse("task.toml lacks [metadata] or [agent]")
    for key in ("kind", "language", "source_url", "source_commit", "licence"):
        if not isinstance(metadata.get(key), str) or not metadata[key]:
            raise refuse(f"[metadata] lacks {key}")
    if metadata["kind"] not in set(Kind):
        raise refuse(f"unknown kind {metadata['kind']!r}")
    kind = Kind(metadata["kind"])
    if metadata["language"] not in LANGUAGES:
        raise refuse(f"unknown language {metadata['language']!r}")
    minutes = metadata.get("expert_minutes")
    if not isinstance(minutes, int) or not 5 <= minutes <= 120:
        raise refuse("expert_minutes is not from 5 to 120")
    if not isinstance(metadata.get("mirror", False), bool):
        raise refuse("[metadata] mirror is not true or false")
    limit = LONG_TIME_LIMIT if kind is Kind.LONG else TIME_LIMIT
    if agent.get("timeout_sec") != limit:
        raise refuse(f"the time limit of a {kind.value} task is {limit} s")
    environment = config.get("environment")
    if (
        not isinstance(environment, Mapping)
        or environment.get("network_mode") not in CLOSED
    ):
        raise refuse(f"[environment] network_mode is not one of {', '.join(CLOSED)}")
    if len(wrong_solutions(folder)) < WRONG_SOLUTIONS:
        raise refuse(f"fewer than {WRONG_SOLUTIONS} wrong solutions under wrong/")
    if not any((folder / name).is_file() for name in LICENCE_FILES):
        raise refuse("no licence file of the source")
    return Task(kind, metadata["language"])
