"""Runs the comparison's runs. From bench/: uv run --locked python -m runner COMMAND

pilot    runs each practice task once for each agent, within the pilot's limits
block    runs one block of an open comparison, after `python -m judge start`
summary  prints what the pilot says about cost
images   builds the images of the tasks of --tasks, so that the runs find them built

The gate runs in a container of its own, which has no file or folder of the host. The
model's key is read from --key-file and goes to the gate over its input. The pilot's
money is counted in one ledger of this user, and a pilot that has begun is continued
only with the --out it began with. Before any run the gate asks the model's API about
the key, and then the model one very small question as the agents ask it, through the
gate and counted in the ledger: nothing begins unless both are answered. A runner stops
when the model has answered none of two runs in a row.
Ctrl-C or SIGTERM stops the runs, removes what was made and leaves no record of them,
so that they are run again.
While the command of --hold-while ends with 0, no new run begins: what runs goes on, and
then the runner ends with the code 75, so that whatever it holds of the machine is free.
The same command goes on where it stopped. With --one-at-a-time the machine has one run
at a time. A computer that breaks before the model was called is tried again. A run
during which memory ran out for a process of the runner is recorded as a failure of the
place, and is run again. A test that cannot be run is tried again on what the run left,
and the run that still has no result gets no record: "not graded" is printed, and the
same command grades it without the model.
"""

import argparse
import json
import math
import os
import signal
import subprocess
import sys
from collections.abc import Callable, Mapping
from dataclasses import asdict
from datetime import UTC, datetime
from pathlib import Path
from random import Random
from types import FrameType

from judge.records import Agent
from judge.rule import Kind
from runner import RunnerError, binary, docker_gate, images, pilot, preflight
from runner.block import BlockRunner
from runner.docker_gate import DockerGate
from runner.execute import SILENT_IN_A_ROW, Executor, Gating, Stage, Task
from runner.harbor_checker import HarborChecker
from runner.harbor_trial import AdamHere, HarborTrial, wants_mirror
from runner.journal import Journal, run_name
from runner.judging import Judge
from runner.prices import HAIKU_5_5, Usd
from taskcheck import CheckError
from taskcheck.metadata import LONG_TIME_LIMIT, TIME_LIMIT, read_task

BENCH = Path(__file__).resolve().parent.parent
KEY = "OPENROUTER_API_KEY"
UPSTREAM = "https://openrouter.ai/api"
LONG_LIMIT = Usd(2.0)
# Not under --out: a second --out would begin the pilot's limit anew.
# "Try again later", as sysexits.h has it.
PUT_OFF = 75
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
    images_command = commands.add_parser("images")
    images_command.add_argument("--tasks", type=Path, default=BENCH / "practice")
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
        command.add_argument(
            "--mirror",
            help="a running container that serves packages, without the versions that "
            "hold an answer; a task that says `mirror` reaches it by the name mirror",
        )
        command.add_argument("--house-rules", type=Path)
        command.add_argument(
            "--adam",
            type=Path,
            metavar="FOLDER",
            help="Adam as it is installed: a folder with bin/adam and libexec/adam/",
        )
        command.add_argument(
            "--hold-while",
            metavar="COMMAND",
            help="a shell command; while it ends with 0, no new run begins and the "
            "runner ends",
        )
        command.add_argument(
            "--one-at-a-time",
            action="store_true",
            help="one run on the machine at a time",
        )
    commands.choices["pilot"].add_argument("--claude-code", required=True)
    commands.choices["pilot"].add_argument(
        "--adam-version", help="the commit that --adam is built from"
    )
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


def need_mirror(arguments: argparse.Namespace, tasks: Mapping[str, Task]) -> None:
    wanting = sorted(name for name, task in tasks.items() if wants_mirror(task.folder))
    if wanting and not arguments.mirror:
        raise RunnerError(f"--mirror is needed by {', '.join(wanting)}")


def gate_of(arguments: argparse.Namespace, ledger: Path, total: Usd) -> DockerGate:
    # The key goes from the file to the gate alone; no program started from here has it.
    os.environ.pop(KEY, None)
    return DockerGate(
        ledger,
        arguments.key_file,
        total,
        arguments.upstream,
        arguments.gate_network,
        arguments.mirror,
    )


def executor(
    arguments: argparse.Namespace,
    stage: Stage,
    gate: Gating,
    claude_version: str,
) -> Executor:
    journal = Journal(arguments.out)
    here = None
    if arguments.adam and isinstance(gate, DockerGate):
        here = AdamHere(arguments.adam, gate.tls_url, gate.secret, gate.label)
    trial = HarborTrial(
        stage.comparison,
        arguments.out / "jobs",
        docker_gate.URL,
        binary.fetch(claude_version, arguments.out / "claude").resolve(),
        arguments.house_rules,
        gate if isinstance(gate, DockerGate) else None,
        here,
    )
    held = held_by(arguments.hold_while)
    running = Executor(stage, gate, journal, trial, held)
    running.one_at_a_time = arguments.one_at_a_time
    return running


def held_by(command: str | None) -> Callable[[], bool]:
    """Whether other work wants the machine, as the command of --hold-while says."""
    if command is None:
        return lambda: False
    return lambda: subprocess.run(command, shell=True, check=False).returncode == 0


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


def run_pilot(arguments: argparse.Namespace) -> bool:
    kinds = kinds_in(arguments.tasks)
    tasks = tasks_of(arguments.tasks, kinds, pilot.RUN_LIMIT, pilot.LONG_RUN_LIMIT)
    need_mirror(arguments, tasks)
    versions = {Agent.CLAUDE_CODE: arguments.claude_code}
    if bool(arguments.adam) != bool(arguments.adam_version):
        raise RunnerError("--adam and --adam-version go together")
    if arguments.adam:
        versions[Agent.ADAM] = arguments.adam_version
    stage = Stage(pilot.PILOT, tasks, versions, HAIKU_5_5.model)
    with gate_of(arguments, PILOT_LEDGER, pilot.TOTAL_LIMIT) as gate:
        keep_to_first_out(arguments.out, PILOT_LEDGER)
        running = executor(arguments, stage, gate, arguments.claude_code)
        pairs_left = pilot.to_do(running, kinds)
        if pairs_left:
            preflight.ask_the_model(gate)
        left = running.do(pairs_left)
    print(f"runs not begun for lack of budget: {len(left)}")
    print_ungraded(running)
    stop_if_halted(running)
    return print_put_off(running)


def run_block(arguments: argparse.Namespace) -> bool:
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
    need_mirror(arguments, tasks)
    if not arguments.adam:
        raise RunnerError("--adam is needed: a block runs both agents")
    ledger, budget = arguments.out / "ledger.jsonl", Usd(arguments.budget)
    with gate_of(arguments, ledger, budget) as gate:
        running = executor(arguments, stage, gate, versions.claude_code)
        blocks = BlockRunner(
            running,
            judge,
            HarborChecker(arguments.tasks),
            lambda: datetime.now(UTC),
            Random(),
        )
        preflight.ask_the_model(gate)
        answer = blocks.run()
    print(f"{answer.verdict}: {answer.reason}")
    print(f"runs still to do: {len(answer.runs_to_do)}")
    print_ungraded(running)
    stop_if_halted(running)
    return print_put_off(running)


def stop_if_halted(running: Executor) -> None:
    if running.halted is not None:
        raise RunnerError(
            f"stopped: the model answered none of {SILENT_IN_A_ROW} runs in a row. "
            f"The provider said: {running.halted}"
        )


def print_ungraded(running: Executor) -> None:
    for run_id in running.ungraded:
        print(f"not graded: {run_name(running.stage.comparison, run_id)}")
    if running.ungraded:
        print("the same command grades them again without calling the model")


def print_put_off(running: Executor) -> bool:
    if running.put_off:
        print(f"runs put off because the machine is wanted: {len(running.put_off)}")
        print("the same command goes on")
    return bool(running.put_off)


def interrupt(_: int, __: FrameType | None) -> None:
    # Once is enough: a second one would cut the removing of what was made.
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    raise KeyboardInterrupt


def main() -> int:
    arguments = parse_arguments()
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    put_off = False
    try:
        match arguments.command:
            case "pilot":
                put_off = run_pilot(arguments)
            case "images":
                images.build(arguments.tasks)
            case "block":
                put_off = run_block(arguments)
            case "summary":
                journal = Journal(arguments.out)
                said = pilot.summary(
                    journal.ends(pilot.PILOT), journal.never_answered(pilot.PILOT)
                )
                print(json.dumps(asdict(said), indent=2))
    except (RunnerError, CheckError, OSError) as error:
        print(f"runner: {error}", file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("runner: stopped", file=sys.stderr)
        return 130
    return PUT_OFF if put_off else 0


if __name__ == "__main__":
    sys.exit(main())
