"""Runs the comparison's runs. From bench/: uv run --locked python -m runner COMMAND

pilot    runs each practice task once for each agent, within the pilot's limits
block    runs one block of an open comparison, after `python -m judge start`
summary  prints what the pilot says about cost

The gate runs in a container of its own, and only it sees the file of --key-file, which
holds the model's key. The pilot's money is counted in one ledger of this user, and a
pilot that has begun is continued only with the --out it began with.
"""

import argparse
import json
import math
import os
import sys
from collections.abc import Mapping
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path
from random import Random

from judge.records import Agent
from judge.rule import Kind
from runner import RunnerError, binary, docker_gate, pilot
from runner.block import BlockRunner
from runner.docker_gate import DockerGate
from runner.execute import Executor, Gating, Stage, Task
from runner.harbor_checker import HarborChecker
from runner.harbor_trial import HarborTrial
from runner.journal import Journal
from runner.judging import Judge
from runner.prices import HAIKU_5_5, Usd
from taskcheck import CheckError
from taskcheck.metadata import LONG_TIME_LIMIT, TIME_LIMIT, read_task

BENCH = Path(__file__).resolve().parent.parent
KEY = "OPENROUTER_API_KEY"
UPSTREAM = "https://openrouter.ai/api"
LONG_LIMIT = Usd(2.0)
# Not under --out: a second --out would begin the pilot's limit anew.
PILOT_LEDGER = Path.home() / ".local" / "state" / "adam-bench" / "pilot-ledger.jsonl"


def dollars(text: str) -> float:
    """A limit that limits: a finite sum above nothing."""
    amount = float(text)
    if not (math.isfinite(amount) and amount > 0):
        raise argparse.ArgumentTypeError(f"not a finite sum above 0: {text}")
    return amount


def parse_arguments(words: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="runner",
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("pilot", "block", "summary"):
        command = commands.add_parser(name)
        command.add_argument("--out", type=Path, required=True, help="of this stage")
        if name == "summary":
            continue
        command.add_argument(
            "--key-file", type=Path, required=True, help="holds the model's key"
        )
        command.add_argument(
            "--gate-network",
            help="a docker network by which the gate goes out, when not one of its own",
        )
        command.add_argument("--upstream", default=UPSTREAM)
        command.add_argument("--house-rules", type=Path)
    commands.choices["pilot"].add_argument("--claude-code", required=True)
    commands.choices["pilot"].add_argument(
        "--tasks", type=Path, default=BENCH / "practice"
    )
    block = commands.choices["block"]
    block.add_argument("--plan", type=Path, required=True)
    block.add_argument("--state", type=Path, required=True)
    block.add_argument("--tasks", type=Path, default=BENCH / "tasks")
    block.add_argument("--run-limit", type=dollars, required=True, help="US dollars")
    block.add_argument("--budget", type=dollars, required=True, help="US dollars")
    return parser.parse_args(words)


def kinds_in(folder: Path) -> dict[str, Kind]:
    found = {
        task.parent.name: read_task(task.parent).kind
        for task in folder.glob("*/task.toml")
    }
    if not found:
        raise RunnerError(f"no tasks in {folder}")
    return found


def tasks_of(
    folder: Path, kinds: Mapping[str, Kind], limit: Usd, long_limit: Usd
) -> dict[str, Task]:
    return {
        name: Task(
            folder / name,
            LONG_TIME_LIMIT if kind is Kind.LONG else TIME_LIMIT,
            long_limit if kind is Kind.LONG else limit,
        )
        for name, kind in kinds.items()
    }


def gate_of(arguments: argparse.Namespace, ledger: Path, total: Usd) -> DockerGate:
    # The key is a file of the gate's alone; no program started from here has it.
    os.environ.pop(KEY, None)
    return DockerGate(
        ledger,
        arguments.key_file,
        total,
        arguments.upstream,
        arguments.gate_network,
    )


def executor(
    arguments: argparse.Namespace,
    stage: Stage,
    gate: Gating,
    claude_version: str,
) -> Executor:
    journal = Journal(arguments.out)
    trial = HarborTrial(
        stage.comparison,
        arguments.out / "jobs",
        docker_gate.URL,
        binary.fetch(claude_version, arguments.out / "claude").resolve(),
        arguments.house_rules,
        gate if isinstance(gate, DockerGate) else None,
    )
    return Executor(stage, gate, journal, trial)


def keep_to_first_out(out: Path, ledger: Path) -> None:
    """Under another --out the runs would take the money of the first for their own."""
    kept = ledger.with_name("pilot-out")
    now = str(out.resolve())
    first = kept.read_text(encoding="utf-8").strip() if kept.exists() else now
    if first != now:
        raise RunnerError(
            f"the pilot was begun with --out {first}. Its runs and their records are "
            "there, and under another --out the money already spent would be counted "
            f"to them a second time. Continue it with --out {first}"
        )
    kept.write_text(now + "\n", encoding="utf-8")


def run_pilot(arguments: argparse.Namespace) -> None:
    kinds = kinds_in(arguments.tasks)
    tasks = tasks_of(arguments.tasks, kinds, pilot.RUN_LIMIT, pilot.LONG_RUN_LIMIT)
    # Adam joins when it has a connection to a computer.
    versions = {Agent.CLAUDE_CODE: arguments.claude_code}
    stage = Stage(pilot.PILOT, tasks, versions, HAIKU_5_5.model)
    with gate_of(arguments, PILOT_LEDGER, pilot.TOTAL_LIMIT) as gate:
        keep_to_first_out(arguments.out, PILOT_LEDGER)
        running = executor(arguments, stage, gate, arguments.claude_code)
        left = running.do(pilot.to_do(running, kinds))
    print(f"runs not begun for lack of budget: {len(left)}")


def run_block(arguments: argparse.Namespace) -> None:
    judge = Judge(arguments.plan, arguments.state, arguments.out / "records.jsonl")
    state = judge.read_state()
    versions = state.last.versions
    kinds = kinds_in(arguments.tasks)
    tasks = tasks_of(arguments.tasks, kinds, Usd(arguments.run_limit), LONG_LIMIT)
    stage = Stage(
        state.number,
        tasks,
        {Agent.ADAM: versions.adam, Agent.CLAUDE_CODE: versions.claude_code},
        versions.model,
    )
    if versions.model != HAIKU_5_5.model:
        raise RunnerError(f"there is no price table for {versions.model}")
    ledger, budget = arguments.out / "ledger.jsonl", Usd(arguments.budget)
    with gate_of(arguments, ledger, budget) as gate:
        blocks = BlockRunner(
            executor(arguments, stage, gate, versions.claude_code),
            judge,
            HarborChecker(arguments.tasks),
            lambda: datetime.now(UTC),
            Random(),
        )
        answer = blocks.run()
    print(f"{answer.verdict}: {answer.reason}")
    print(f"runs still to do: {len(answer.runs_to_do)}")


def main() -> int:
    arguments = parse_arguments()
    try:
        match arguments.command:
            case "pilot":
                run_pilot(arguments)
            case "block":
                run_block(arguments)
            case "summary":
                ends = Journal(arguments.out).ends(pilot.PILOT)
                print(json.dumps(asdict(pilot.summary(ends)), indent=2))
    except (RunnerError, CheckError, OSError) as error:
        print(f"runner: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
