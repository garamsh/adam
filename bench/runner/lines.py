"""Files of one JSON object on each line, which are only ever added to."""

import json
import os
from collections.abc import Mapping
from pathlib import Path

from runner import RunnerError


def append(path: Path, entry: Mapping[str, object]) -> None:
    """The entry is on the disk when this returns."""
    with path.open("a", encoding="utf-8") as file:
        file.write(json.dumps(entry) + "\n")
        file.flush()
        os.fsync(file.fileno())


def read(path: Path) -> list[dict[str, object]]:
    """The entries of a file; none when there is no file."""
    if not path.exists():
        return []
    entries = []
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        try:
            entry = json.loads(line)
        except ValueError as error:
            raise RunnerError(f"{path}, line {number}: not JSON") from error
        if not isinstance(entry, dict):
            raise RunnerError(f"{path}, line {number}: not an object")
        entries.append(entry)
    return entries
