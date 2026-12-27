"""Runs the comparison's judge. From bench/: python3 -m judge COMMAND PLAN STATE ...

start    begins a comparison, right before its first run
verdict  prints the verdict on the records so far as JSON, and writes its end
check    writes what the check of a task found, for a task that the verdict asked for
abandon  gives an open comparison up, which counts as a failed attempt
"""

import argparse
import json
import os
import sys
from dataclasses import asdict
from pathlib import Path

from judge.fields import InputError
from judge.plan import Plan, parse_plan
from judge.records import parse_records
from judge.report import Report, judge
from judge.state import (
    Check,
    State,
    Versions,
    abandon,
    add_check,
    format_state,
    parse_state,
    settle,
    start,
)


def parse_arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        prog="judge",
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("start", "verdict", "check", "abandon"):
        command = commands.add_parser(name)
        command.add_argument("plan", type=Path)
        command.add_argument("state", type=Path)
        if name in ("verdict", "check"):
            command.add_argument("records", type=Path)
        if name == "check":
            command.add_argument("task")
            command.add_argument("result", type=Check, choices=list(Check))
        if name == "start":
            command.add_argument("--adam", required=True, help="the commit")
            command.add_argument("--claude-code", required=True, help="the version")
            command.add_argument("--model", required=True, help="with its date")
            command.add_argument(
                "--stability", required=True, choices=("passed", "failed")
            )
    return parser.parse_args()


def read_state(path: Path) -> State:
    return parse_state(path.read_text(encoding="utf-8")) if path.exists() else State()


def write_state(path: Path, state: State) -> None:
    """Leaves the old file whole when the write is cut off."""
    unfinished = path.with_name(path.name + ".new")
    with unfinished.open("w", encoding="utf-8") as file:
        file.write(format_state(state))
        file.flush()
        os.fsync(file.fileno())
    unfinished.replace(path)


def report_on(records: Path, plan: Plan, state: State) -> Report:
    with records.open(encoding="utf-8") as lines:
        return judge(plan, state, parse_records(lines, plan, state))


def run(arguments: argparse.Namespace) -> None:
    plan = parse_plan(arguments.plan.read_text(encoding="utf-8"))
    state = read_state(arguments.state)
    output = ""
    match arguments.command:
        case "start":
            if arguments.stability != "passed":
                raise InputError("a stability test did not pass on this commit")
            versions = Versions(arguments.adam, arguments.claude_code, arguments.model)
            state = start(state, versions, plan.digest)
            output = json.dumps({"comparison": state.number, "attempt": state.attempt})
        case "verdict":
            report = report_on(arguments.records, plan, state)
            state = settle(state, report.verdict)
            output = json.dumps(asdict(report), indent=2)
        case "check":
            if (
                arguments.task
                not in report_on(arguments.records, plan, state).tasks_to_check
            ):
                raise InputError(f"no check of {arguments.task} was asked for")
            state = add_check(state, arguments.task, arguments.result)
        case "abandon":
            state = abandon(state)
    write_state(arguments.state, state)
    if output:
        print(output)


def main() -> int:
    try:
        run(parse_arguments())
    except (InputError, OSError) as error:
        print(f"judge: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
