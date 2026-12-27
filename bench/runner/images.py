"""Builds the images of the tasks ahead of their runs.

Building takes cores, and a run mostly waits for the model: on a machine that is shared,
this is asked for by itself, with the cores it needs. A run then finds the layers in the
builder's cache. BUILDX_BUILDER names the builder, for this and for the runs.
"""

import subprocess
import tempfile
from collections.abc import Iterator
from pathlib import Path

from runner import RunnerError
from runner.harbor_trial import computer_of


def contexts(tasks: Path, copies: Path) -> Iterator[Path]:
    """The folders that an image of a task is built from, as a run builds it."""
    for task in sorted(path.parent for path in tasks.glob("*/task.toml")):
        # The task's computer is built with what the runner adds to it.
        copy = computer_of(task, copies)
        for part in ("environment", "tests"):
            yield from sorted(x.parent for x in (copy / part).rglob("Dockerfile"))


def build(tasks: Path) -> None:
    with tempfile.TemporaryDirectory(prefix="adam-images-") as folder:
        for context in contexts(tasks, Path(folder)):
            name = context.relative_to(folder)
            print(f"building {name}", flush=True)
            words = ["docker", "buildx", "build", "--output", "type=cacheonly"]
            done = subprocess.run([*words, str(context)], check=False)
            if done.returncode != 0:
                raise RunnerError(f"the image of {name} was not built")
