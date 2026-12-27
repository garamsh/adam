"""Checks the task folders that differ from BASE. From bench/: python -m taskcheck

BASE is the commit to compare with and SHARD, when given, is "k/n". Each chosen task is
run by Harbor five times with its solution, which has to pass, and five times with an
agent that does nothing, which has to fail.
"""

import os
import subprocess
import sys
import tempfile
from pathlib import Path

from taskcheck import CheckError
from taskcheck.folders import ROOTS, select, shard
from taskcheck.metadata import read_task
from taskcheck.results import ATTEMPTS, read_trials, unexpected

BENCH = Path(__file__).resolve().parent.parent
# Harbor's agent that runs the task's solution, and its agent that does nothing.
AGENTS = {"oracle": 1.0, "nop": 0.0}
AT_ONCE = 2
LOG_LINES = 60


def changed_paths(base: str) -> list[str]:
    command = ["git", "diff", "--name-only", "--relative", f"{base}...HEAD"]
    done = subprocess.run(
        command, cwd=BENCH, capture_output=True, text=True, check=False
    )
    if done.returncode != 0:
        raise CheckError(f"git cannot compare with {base!r}: {done.stderr.strip()}")
    return done.stdout.splitlines()


def show_logs(trial: Path) -> None:
    for log in sorted(trial.rglob("*.txt")):
        lines = log.read_text(encoding="utf-8", errors="replace").splitlines()
        print(f"--- {log.relative_to(trial)}", *lines[-LOG_LINES:], sep="\n")


def check(folder: Path, agent: str, wanted: float, out: Path) -> list[str]:
    command = ["harbor", "run", "--path", str(folder), "--agent", agent]
    command += ["--n-attempts", str(ATTEMPTS), "--n-concurrent", str(AT_ONCE)]
    command += ["--jobs-dir", str(out), "--job-name", agent, "--yes"]
    subprocess.run(command, check=False)
    trials = read_trials(out / agent)
    found = unexpected(trials, wanted)
    if found:
        for trial in trials:
            if trial.reward != wanted or trial.error is not None:
                show_logs(trial.folder)
                break
    return [f"{folder.name} with {agent}: {line}" for line in found]


def main() -> int:
    base = os.environ.get("BASE")
    if not base:
        raise CheckError("BASE is not set")
    folders = [
        f"{root}/{task.parent.name}"
        for root in ROOTS
        for task in (BENCH / root).glob("*/task.toml")
    ]
    chosen = shard(select(changed_paths(base), folders), os.environ.get("SHARD", "1/1"))
    print(f"tasks to check: {len(chosen)} {chosen}", flush=True)
    found = []
    for name in chosen:
        read_task(BENCH / name)
        with tempfile.TemporaryDirectory() as out:
            for agent, wanted in AGENTS.items():
                found += check(BENCH / name, agent, wanted, Path(out))
    print(*(found or ["every chosen task is sound"]), sep="\n")
    return 1 if found else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except CheckError as refusal:
        sys.exit(f"taskcheck: {refusal}")
