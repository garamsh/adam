"""What a stage has done, on disk: which runs started, and the records of them.

The records file is the one the judge reads, and it is the truth about what is done. A
run that started and has no record was cut off with the runner.
"""

import secrets
import threading
from collections.abc import Mapping
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import cast

from judge.records import Agent, End, RunId
from runner import RunnerError, lines
from runner.ledger import RunName, Spending

# In a record's `explain`: the model was asked and answered not once.
NEVER_ANSWERED = "model_never_answered"


def run_name(comparison: int, run_id: RunId) -> RunName:
    """The name of a run in the ledger."""
    parts = (comparison, run_id.task, run_id.run, run_id.try_number, run_id.agent)
    return RunName("/".join(str(part) for part in parts))


def id_fields(comparison: int, run_id: RunId) -> dict[str, object]:
    return {
        "comparison": comparison,
        "task": run_id.task,
        "agent": run_id.agent.value,
        "run": run_id.run,
        "try": run_id.try_number,
    }


def run_id_of(entry: Mapping[str, object]) -> RunId:
    try:
        return RunId(
            str(entry["task"]),
            int(str(entry["run"])),
            int(str(entry["try"])),
            Agent(str(entry["agent"])),
        )
    except (KeyError, ValueError) as error:
        raise RunnerError(f"not a run: {entry!r}") from error


def mark_of(path: Path, starts: Path) -> str:
    """What tells the runs of one folder from those of others; made with the folder.

    A folder whose runs started before there were marks has none, so that they keep
    the names that the ledger has them under.
    """
    if path.exists():
        return path.read_text(encoding="utf-8").strip()
    if starts.exists():
        return ""
    mark = secrets.token_hex(4)
    path.write_text(mark + "\n", encoding="utf-8")
    return mark


@dataclass(frozen=True)
class Record:
    """One line of the records file; judge/records.py says what each field is."""

    comparison: int
    run_id: RunId
    version: str
    model: str
    end: End
    seconds: float
    model_calls: int
    cost_usd: float
    explain: Mapping[str, object] = field(default_factory=dict)

    def entry(self) -> dict[str, object]:
        return {
            **id_fields(self.comparison, self.run_id),
            "version": self.version,
            "model": self.model,
            "end": self.end.value,
            "seconds": self.seconds,
            "model_calls": self.model_calls,
            "cost_usd": self.cost_usd,
            "explain": dict(self.explain),
        }


class Journal:
    def __init__(self, folder: Path) -> None:
        folder.mkdir(parents=True, exist_ok=True)
        self.records = folder / "records.jsonl"
        self.starts = folder / "starts.jsonl"
        self.blocks = folder / "blocks.jsonl"
        self.held_back = folder / "ungraded.jsonl"
        self.records.touch()
        self.lock = threading.Lock()
        self.mark = mark_of(folder / "mark", self.starts)

    def name(self, comparison: int, run_id: RunId) -> RunName:
        """The name of a run of this folder in the ledger.

        A ledger can be older than the folder, and hold a run of another folder that
        did the same task: the mark keeps the money of the two apart.
        """
        name = run_name(comparison, run_id)
        return RunName(f"{self.mark}/{name}") if self.mark else name

    def start(self, comparison: int, run_id: RunId, version: str, model: str) -> None:
        entry = id_fields(comparison, run_id) | {"version": version, "model": model}
        with self.lock:
            lines.append(self.starts, entry)

    def record(self, record: Record) -> None:
        with self.lock:
            lines.append(self.records, record.entry())

    def hold(self, record: Record) -> None:
        """Keeps a run whose agent is done until its test has been run.

        Its end and its cost are not kept: the test gives one, the ledger the other.
        """
        entry = record.entry()
        for later in ("end", "model_calls", "cost_usd"):
            del entry[later]
        with self.lock:
            lines.append(self.held_back, entry)

    def ungraded(self, comparison: int) -> dict[RunId, Record]:
        """The runs that are held and have no record, with no end and no cost yet."""
        with self.lock:
            recorded = self.ends(comparison)
            return {
                run_id: Record(
                    comparison,
                    run_id,
                    str(entry["version"]),
                    str(entry["model"]),
                    End.TESTS_NOT_RUN,
                    float(str(entry["seconds"])),
                    0,
                    0.0,
                    dict(cast("Mapping[str, object]", entry["explain"])),
                )
                for entry in lines.read(self.held_back)
                if entry["comparison"] == comparison
                and (run_id := run_id_of(entry)) not in recorded
            }

    def ends(self, comparison: int) -> dict[RunId, tuple[End, float]]:
        """The end and the cost of each run of a comparison that has a record."""
        return {
            run_id_of(entry): (
                End(str(entry["end"])),
                float(str(entry["cost_usd"])),
            )
            for entry in lines.read(self.records)
            if entry["comparison"] == comparison
        }

    def never_answered(self, comparison: int) -> int:
        """How many of the runs with a record the model answered not once."""
        return sum(
            bool(cast("Mapping[str, object]", entry["explain"]).get(NEVER_ANSWERED))
            for entry in lines.read(self.records)
            if entry["comparison"] == comparison
        )

    def recover(self, ledger: Spending) -> list[RunId]:
        """Writes a record for each run that was cut off, and returns those runs.

        Its test was not run, so the place failed it. What it cost is in the ledger.
        A run that is held for its test is not cut off.
        """
        done = [*lines.read(self.records), *lines.read(self.held_back)]
        recorded = {(entry["comparison"], run_id_of(entry)) for entry in done}
        cut_off = []
        for entry in lines.read(self.starts):
            comparison, run_id = int(str(entry["comparison"])), run_id_of(entry)
            if (comparison, run_id) in recorded:
                continue
            spent = ledger.spent(self.name(comparison, run_id))
            self.record(
                Record(
                    comparison,
                    run_id,
                    str(entry["version"]),
                    str(entry["model"]),
                    End.TESTS_NOT_RUN,
                    0,
                    spent.calls,
                    spent.cost_usd,
                    {"cut_off": "the runner ended before the run did"},
                )
            )
            cut_off.append(run_id)
        return cut_off

    def block_starts(self, comparison: int) -> dict[int, datetime]:
        return {
            int(str(entry["block"])): datetime.fromisoformat(str(entry["began"]))
            for entry in lines.read(self.blocks)
            if entry["comparison"] == comparison
        }

    def begin_block(self, comparison: int, block: int, now: datetime) -> None:
        entry = {"comparison": comparison, "block": block, "began": now.isoformat()}
        lines.append(self.blocks, entry)
