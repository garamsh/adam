"""A run in a container of this machine, by Harbor, with the task's own test.

The place is swapped behind Harbor's environment and the agent behind its import path.
A MICA computer and Adam have neither yet.
"""

import json
import os
import shutil
import subprocess
import tomllib
from contextlib import AbstractContextManager, nullcontext
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Protocol
from urllib.parse import urlsplit

from judge.records import Agent
from judge.rule import Kind
from runner import RunnerError, docker_gate
from runner.journal import run_name
from runner.trial import AgentEnd, ComputerFailed, Finished, Job

BENCH = Path(__file__).resolve().parent.parent
CLAUDE_CODE = "runner.claude_code:ClaudeCode"
# The agent is not root, as a bot's is not, and may use sudo. The computer has no
# network once it runs, so this is put in when its image is built.
SUDO = """
# Added by the runner.
USER root
RUN command -v sudo \\
    || (apt-get update && apt-get install -y --no-install-recommends sudo)
"""


def computer_of(folder: Path, into: Path) -> Path:
    """A copy of the task whose image holds what the agent's user needs."""
    copy = into / folder.name
    shutil.rmtree(copy, ignore_errors=True)

    def answers(directory: str, _: list[str]) -> set[str]:
        return {"solution", "wrong"} if Path(directory) == folder else set()

    shutil.copytree(folder, copy, ignore=answers)
    with (copy / "environment" / "Dockerfile").open("a", encoding="utf-8") as file:
        file.write(SUDO)
    return copy


def kill_of(folder: Path, time_limit: float) -> dict[str, object]:
    """When the agent of a task of the resumed kind is killed."""
    with (folder / "task.toml").open("rb") as file:
        metadata = tomllib.load(file)["metadata"]
    if Kind(metadata["kind"]) is not Kind.RESUMED:
        return {}
    mark = metadata.get("kill_mark")
    if not isinstance(mark, str) or not mark:
        raise RunnerError(f"{folder.name}: a resumed task without a kill_mark")
    return {"kill_mark": mark, "kill_latest": int(time_limit // 3)}


def seconds_between(timing: object) -> float | None:
    if not isinstance(timing, dict):
        return None
    start, end = timing.get("started_at"), timing.get("finished_at")
    if not isinstance(start, str) or not isinstance(end, str):
        return None
    taken = datetime.fromisoformat(end) - datetime.fromisoformat(start)
    return taken.total_seconds()


def read_result(job: Path) -> Finished:
    """What Harbor wrote of the one trial of a job."""
    results = list(job.glob("*/result.json"))
    if len(results) != 1:
        raise ComputerFailed(f"{job.name}: Harbor wrote no result of the trial")
    result = json.loads(results[0].read_text(encoding="utf-8"))
    failure = result.get("exception_info") or {}
    kind = failure.get("exception_type")
    seconds = seconds_between(result.get("agent_execution"))
    if seconds is None:
        raise ComputerFailed(f"{job.name}: the agent did not run: {kind}")
    rewards = (result.get("verifier_result") or {}).get("rewards") or {}
    reward = rewards.get("reward")
    agent = AgentEnd.DONE
    if kind == "AgentTimeoutError":
        agent = AgentEnd.TIMED_OUT
    elif kind == "NonZeroAgentExitCodeError":
        agent = AgentEnd.FAILED
    elif reward is None and kind is not None:
        return Finished(agent, seconds, None, {"exception": kind})
    explain = dict((result.get("agent_result") or {}).get("metadata") or {})
    if kind is not None:
        explain["exception"] = kind
    return Finished(agent, seconds, None if reward is None else float(reward), explain)


class Networks(Protocol):
    def network(self, run: str) -> AbstractContextManager[str]: ...


@dataclass(frozen=True)
class HarborTrial:
    comparison: int
    jobs: Path
    # The gate as a container reaches it.
    gate_url: str
    claude: Path
    house_rules: Path | None = None
    # Gives each run a network of its own with the gate on it.
    networks: Networks | None = None

    def command(
        self, job: Job, folder: Path, name: str, network: str | None = None
    ) -> list[str]:
        if job.run_id.agent is not Agent.CLAUDE_CODE:
            raise ComputerFailed("Adam has no connection to a computer yet")
        settings: dict[str, object] = {
            "binary": str(self.claude),
            "version": job.version,
            "model": job.model,
            "gate_url": f"{self.gate_url}/{job.token}",
        }
        settings |= kill_of(job.folder, job.time_limit)
        if self.house_rules:
            settings["house_rules"] = str(self.house_rules.resolve())
        words = ["harbor", "run", "--path", str(folder.resolve())]
        words += ["--agent", CLAUDE_CODE, "--n-attempts", "1"]
        words += ["--jobs-dir", str(self.jobs.resolve()), "--job-name", name, "--yes"]
        # The one way out of a task without network: the way to the model.
        words += ["--allow-agent-host", str(urlsplit(self.gate_url).hostname)]
        if network:
            # The task's computer is on the run's network and on no other.
            override = self.jobs.resolve() / f"{name}.network.json"
            default = {"name": network, "external": True}
            override.write_text(json.dumps({"networks": {"default": default}}))
            words += ["--extra-docker-compose", str(override)]
        return [*words, "--ak", f"settings={json.dumps(settings)}"]

    def run(self, job: Job) -> Finished:
        name = run_name(self.comparison, job.run_id).replace("/", "-")
        self.jobs.mkdir(parents=True, exist_ok=True)
        folder = computer_of(job.folder, self.jobs / "computers" / name)
        on = self.networks.network(name) if self.networks else nullcontext()
        with on as network:
            words = self.command(job, folder, name, network)
            with (self.jobs / f"{name}.log").open("w", encoding="utf-8") as log:
                # Harbor is a program of its own, and imports the agent from here.
                path = os.environ | {"PYTHONPATH": str(BENCH)}
                try:
                    subprocess.run(
                        words,
                        cwd=BENCH,
                        env=path,
                        stdout=log,
                        stderr=log,
                        check=False,
                    )
                finally:
                    if self.networks:
                        trials = (self.jobs / name).glob("*/")
                        docker_gate.remove_compose(trial.name for trial in trials)
        return read_result(self.jobs / name)
