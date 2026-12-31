"""A run in a container of this machine, by Harbor, with the task's own test.

Each agent is behind its import path, and both get the same of Harbor: the image, the
limits and the network of the task are those of the task, whichever agent works in it.
"""

import json
import os
import shutil
import signal
import subprocess
import threading
import tomllib
from contextlib import AbstractContextManager, nullcontext
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Protocol
from urllib.parse import urlsplit

from judge.records import Agent
from judge.rule import Kind
from runner import RunnerError, docker_gate
from runner.journal import run_name
from runner.trial import WAITED_FROM, AgentEnd, ComputerFailed, Finished, Job

BENCH = Path(__file__).resolve().parent.parent
CLAUDE_CODE = "runner.claude_code:ClaudeCode"
ADAM = "runner.adam:Adam"
# How long a stopped Harbor has to take its computer down before it is killed.
STOP_WITHIN = 120.0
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


def wants_mirror(folder: Path) -> bool:
    with (folder / "task.toml").open("rb") as file:
        return tomllib.load(file)["metadata"].get("mirror", False) is True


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
    timing = result.get("agent_execution")
    metadata = (result.get("agent_result") or {}).get("metadata") or {}
    # A run that is over in a wait: the agent's last answer came before it, and the
    # task's time limit cut off the wait and not the work.
    if waited_from := metadata.get(WAITED_FROM):
        timing = (timing or {}) | {"finished_at": waited_from}
        if kind == "AgentTimeoutError":
            kind = None
    seconds = seconds_between(timing)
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
    explain = dict(metadata)
    if kind is not None:
        explain["exception"] = kind
    return Finished(agent, seconds, None if reward is None else float(reward), explain)


class Networks(Protocol):
    def network(
        self, run: str, mirror: bool = False
    ) -> AbstractContextManager[str]: ...


@dataclass(frozen=True)
class AdamHere:
    """What Adam's body on this machine is started from and reaches the model by."""

    # A folder with bin/adam and libexec/adam/, as it is installed.
    install: Path
    # The gate as the body reaches it, over TLS, and the authority of its certificate.
    gate_url: str
    authority: Path
    # The label of what the runner removes when it ends.
    label: str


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
    adam: AdamHere | None = None
    running: set[subprocess.Popen[bytes]] = field(default_factory=set)
    stopped: threading.Event = field(default_factory=threading.Event)

    def stop(self) -> None:
        self.stopped.set()
        going = list(self.running)
        for harbor in going:
            # As Ctrl-C does, on which Harbor takes its computers down.
            harbor.send_signal(signal.SIGINT)
        for harbor in going:
            try:
                harbor.wait(STOP_WITHIN)
            except subprocess.TimeoutExpired:
                harbor.kill()

    def harbor(self, words: list[str], log: Path) -> None:
        # Harbor is a program of its own, and imports the agent from here.
        path = os.environ | {"PYTHONPATH": str(BENCH)}
        with (
            log.open("wb") as into,
            subprocess.Popen(
                words, cwd=BENCH, env=path, stdout=into, stderr=into
            ) as harbor,
        ):
            self.running.add(harbor)
            try:
                if self.stopped.is_set():
                    harbor.send_signal(signal.SIGINT)
                harbor.wait()
            finally:
                self.running.discard(harbor)

    def command(
        self, job: Job, folder: Path, name: str, network: str | None = None
    ) -> list[str]:
        settings: dict[str, object] = {"version": job.version, "model": job.model}
        if job.run_id.agent is Agent.CLAUDE_CODE:
            agent = CLAUDE_CODE
            settings["binary"] = str(self.claude)
            settings["gate_url"] = f"{self.gate_url}/{job.token}"
        elif self.adam:
            agent = ADAM
            settings["install"] = str(self.adam.install.resolve())
            settings["gate_url"] = f"{self.adam.gate_url}/{job.token}"
            settings["authority"] = str(self.adam.authority)
            settings["label"] = self.adam.label
        else:
            raise ComputerFailed("the runner was given no Adam")
        settings |= kill_of(job.folder, job.time_limit)
        if self.house_rules:
            settings["house_rules"] = str(self.house_rules.resolve())
        words = ["harbor", "run", "--path", str(folder.resolve())]
        words += ["--agent", agent, "--n-attempts", "1"]
        words += ["--jobs-dir", str(self.jobs.resolve()), "--job-name", name, "--yes"]
        # The one way out of a task without network: the way to the model.
        words += ["--allow-agent-host", str(urlsplit(self.gate_url).hostname)]
        if wants_mirror(job.folder):
            words += ["--allow-agent-host", "mirror"]
        if network:
            # The task's computer is on the run's network and on no other.
            override = self.jobs.resolve() / f"{name}.network.json"
            default = {"name": network, "external": True}
            override.write_text(json.dumps({"networks": {"default": default}}))
            words += ["--extra-docker-compose", str(override)]
        return [*words, "--ak", f"settings={json.dumps(settings)}"]

    def name_of(self, job: Job) -> str:
        return run_name(self.comparison, job.run_id).replace("/", "-")

    def left_by(self, job: Job) -> Path | None:
        """The trial folder of a run that holds what a test can be run on."""
        found = list((self.jobs / self.name_of(job)).glob("*/artifacts/manifest.json"))
        return found[0].parent.parent if len(found) == 1 else None

    def can_regrade(self, job: Job) -> bool:
        # A test that runs in the agent's computer needs that computer.
        with (job.folder / "task.toml").open("rb") as file:
            verifier = tomllib.load(file).get("verifier", {})
        separate = verifier.get("environment_mode") == "separate"
        return separate and self.left_by(job) is not None

    def regrade(self, job: Job) -> float | None:
        name, source = self.name_of(job), self.left_by(job)
        if source is None:
            return None
        into = self.jobs.resolve() / "regrades"
        number = len(list(into.glob(f"{name}-*"))) + 1
        trial = f"{name}-{number}"
        words = ["harbor", "trial", "regrade", str(source.resolve())]
        words += ["--task-path", str(job.folder.resolve())]
        words += ["--trials-dir", str(into), "--trial-name", trial]
        try:
            self.harbor(words, self.jobs / f"{trial}.log")
        finally:
            if self.networks:
                docker_gate.remove_compose([trial])
        result = into / trial / "result.json"
        if not result.exists():
            return None
        graded = json.loads(result.read_text(encoding="utf-8"))
        rewards = (graded.get("verifier_result") or {}).get("rewards") or {}
        reward = rewards.get("reward")
        return None if reward is None else float(reward)

    def run(self, job: Job) -> Finished:
        name = self.name_of(job)
        self.jobs.mkdir(parents=True, exist_ok=True)
        # Harbor goes on with a job it finds; a try before this one is put aside.
        earlier = self.jobs / name
        if earlier.exists():
            number = len(list(self.jobs.glob(f"{name}.earlier-*"))) + 1
            earlier.rename(self.jobs / f"{name}.earlier-{number}")
        folder = computer_of(job.folder, self.jobs / "computers" / name)
        mirror = wants_mirror(job.folder)
        on = self.networks.network(name, mirror) if self.networks else nullcontext()
        with on as network:
            words = self.command(job, folder, name, network)
            try:
                self.harbor(words, self.jobs / f"{name}.log")
            finally:
                if self.networks:
                    trials = (self.jobs / name).glob("*/")
                    docker_gate.remove_compose(trial.name for trial in trials)
        return read_result(self.jobs / name)
