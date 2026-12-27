"""Runs the comparison's runs. From bench/: uv run --locked python -m runner COMMAND

pilot    runs each practice task once for each agent, within the pilot's limits
block    runs one block of an open comparison, after `python -m judge start`
summary  prints what the pilot says about cost

The model's key is read from the variable OPENROUTER_API_KEY, and stays in the gate.
The pilot's money is counted in one ledger of this user, whatever --out is.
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
from urllib.parse import urlsplit

from judge.records import Agent
from judge.rule import Kind
from runner import RunnerError, binary, listeners, pilot
from runner.block import BlockRunner
from runner.execute import Executor, Stage, Task
from runner.gate import Gate, Upstream
from runner.harbor_checker import HarborChecker
from runner.harbor_trial import HarborTrial
from runner.journal import Journal
from runner.judging import Judge
from runner.ledger import Ledger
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
            "--gate-host",
            required=True,
            help="an address of this machine that the gate listens on",
        )
        command.add_argument("--gate-port", type=int, default=0)
        command.add_argument(
            "--gate-url",
            help="where containers reach the gate, when it is not where it listens",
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


def executor(
    arguments: argparse.Namespace,
    stage: Stage,
    ledger: Path,
    total: Usd,
    claude_version: str,
) -> Executor:
    # Taken out of the environment, so that no program started from here has it.
    key = os.environ.pop(KEY, "")
    if not key.strip():
        raise RunnerError(f"{KEY} is not set")
    journal = Journal(arguments.out)
    gate = Gate(
        (arguments.gate_host, arguments.gate_port),
        Upstream(arguments.upstream, key),
        Ledger(ledger),
        HAIKU_5_5,
        total,
    )
    port = gate.server_address[1]
    reached = arguments.gate_url or f"http://{arguments.gate_host}:{port}"
    parts = urlsplit(reached)
    mine = {parts.port or 80}
    if parts.hostname == arguments.gate_host:
        mine.add(port)
    listeners.refuse_others(str(parts.hostname), mine)
    gate.serve_in_background()
    trial = HarborTrial(
        stage.comparison,
        arguments.out / "jobs",
        reached,
        binary.fetch(claude_version, arguments.out / "claude").resolve(),
        arguments.house_rules,
    )
    return Executor(stage, gate, journal, trial)


def run_pilot(arguments: argparse.Namespace) -> None:
    kinds = kinds_in(arguments.tasks)
    tasks = tasks_of(arguments.tasks, kinds, pilot.RUN_LIMIT, pilot.LONG_RUN_LIMIT)
    # Adam joins when it has a connection to a computer.
    versions = {Agent.CLAUDE_CODE: arguments.claude_code}
    stage = Stage(pilot.PILOT, tasks, versions, HAIKU_5_5.model)
    running = executor(
        arguments, stage, PILOT_LEDGER, pilot.TOTAL_LIMIT, arguments.claude_code
    )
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
    running = executor(
        arguments,
        stage,
        arguments.out / "ledger.jsonl",
        Usd(arguments.budget),
        versions.claude_code,
    )
    blocks = BlockRunner(
        running,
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
