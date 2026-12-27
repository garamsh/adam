"""What Harbor's trials of one task by one agent found."""

import json
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path

ATTEMPTS = 5


@dataclass(frozen=True)
class Trial:
    folder: Path
    reward: float | None
    error: str | None


def read_trials(job: Path) -> list[Trial]:
    """The trials under a job folder: each has a result.json that names its trial."""
    trials = []
    for path in sorted(job.glob("*/result.json")):
        result = json.loads(path.read_text(encoding="utf-8"))
        verified = result.get("verifier_result")
        rewards = verified.get("rewards") if isinstance(verified, Mapping) else None
        reward = rewards.get("reward") if isinstance(rewards, Mapping) else None
        raised = result.get("exception_info")
        error = None
        if isinstance(raised, Mapping):
            error = f"{raised.get('exception_type')}: {raised.get('exception_message')}"
        trials.append(
            Trial(
                path.parent,
                float(reward) if isinstance(reward, int | float) else None,
                error,
            )
        )
    return trials


def unexpected(
    trials: list[Trial], wanted: float, attempts: int = ATTEMPTS
) -> list[str]:
    """Why these trials are not so many that each ended with the wanted reward."""
    found = [
        f"{trial.folder.name}: reward {trial.reward}, {trial.error or 'no error'}"
        for trial in trials
        if trial.reward != wanted or trial.error is not None
    ]
    if len(trials) != attempts:
        found.append(f"{len(trials)} trials, not {attempts}")
    return found
