"""Checks the task folders that differ from BASE. From bench/: python -m taskcheck

BASE is the commit to compare with and SHARD, when given, is "k/n". Each chosen task is
run by Harbor five times with its solution, which has to pass, five times with an agent
that does nothing, which has to fail, and once with each of its wrong solutions, which
have to fail too.
"""

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from taskcheck import CheckError
from taskcheck.folders import ROOTS, select, shard
from taskcheck.metadata import read_task, wrong_solutions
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


def run(folder: Path, agent: str, job: str, attempts: int, out: Path) -> None:
    command = ["harbor", "run", "--path", str(folder), "--agent", agent]
    command += ["--n-attempts", str(attempts), "--n-concurrent", str(AT_ONCE)]
    command += ["--jobs-dir", str(out), "--job-name", job, "--yes"]
    subprocess.run(command, check=False)


def judge(job: Path, wanted: float, attempts: int) -> list[str]:
    trials = read_trials(job)
    found = unexpected(trials, wanted, attempts)
    if found:
        for trial in trials:
            if trial.reward != wanted or trial.error is not None:
                show_logs(trial.folder)
                break
    return found


def check(folder: Path, agent: str, wanted: float, out: Path) -> list[str]:
    run(folder, agent, agent, ATTEMPTS, out)
    found = judge(out / agent, wanted, ATTEMPTS)
    return [f"{folder.name} with {agent}: {line}" for line in found]


def with_solution(folder: Path, solution: Path, into: Path) -> Path:
    """A copy of a task whose solution is another one, for Harbor's oracle to run."""
    copy = into / solution.name / folder.name
    shutil.copytree(folder, copy, ignore=shutil.ignore_patterns("solution", "wrong"))
    shutil.copytree(solution, copy / "solution")
    return copy


def check_wrong(folder: Path, solution: Path, out: Path) -> list[str]:
    job = f"wrong-{solution.name}"
    run(with_solution(folder, solution, out / "copies"), "oracle", job, 1, out)
    found = judge(out / job, 0.0, 1)
    return [f"{folder.name} with {job}: {line}" for line in found]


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
            for solution in wrong_solutions(BENCH / name):
                found += check_wrong(BENCH / name, solution, Path(out))
    print(*(found or ["every chosen task is sound"]), sep="\n")
    return 1 if found else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except CheckError as refusal:
        sys.exit(f"taskcheck: {refusal}")
