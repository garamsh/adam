"""Which task folders a change calls for, and which of them a shard takes."""

from collections.abc import Iterable, Sequence
from pathlib import PurePosixPath

from taskcheck import CheckError

ROOTS = ("practice", "tasks")
# A change to any of these can change what a check finds, so all are checked again.
CHECKER = ("taskcheck/", "tasks-check.sh", "pyproject.toml", "uv.lock")


def select(changed: Iterable[str], folders: Sequence[str]) -> list[str]:
    """The folders to check. Both arguments are paths from bench/."""
    changed = list(changed)
    if any(path.startswith(CHECKER) for path in changed):
        return sorted(folders)
    touched = {"/".join(PurePosixPath(path).parts[:2]) for path in changed}
    return sorted(touched.intersection(folders))


def shard(folders: Sequence[str], spec: str) -> list[str]:
    """Part k of n of the folders, for a spec written "k/n"."""
    part, _, count = spec.partition("/")
    if not (part.isdecimal() and count.isdecimal() and 1 <= int(part) <= int(count)):
        raise CheckError(f"the shard is not k/n: {spec!r}")
    return list(folders)[int(part) - 1 :: int(count)]
