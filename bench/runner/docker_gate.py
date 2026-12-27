"""Runs the gate in a container of its own, and gives each run a network with it.

A run's network is internal and the host has no address on it, so that from there
neither the internet nor another port of this machine is reached: only the gate, under
the name `gate`. The gate alone is also on a network that leads out. The key is a file
that only the gate's container sees. Everything made here carries one label per ledger,
and is removed when the runner ends, or when it next begins after being killed. The one
thing not made here is a package mirror, which is only connected and disconnected.
"""

import fcntl
import hashlib
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from collections.abc import Callable, Iterable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from runner import RunnerError
from runner.certs import Authority
from runner.gate import RunGate, Token
from runner.gate_service import PORT, SOCKET, TLS_PORT
from runner.ledger import RunName, Spent
from runner.prices import Usd

IMAGE = (
    "python:3.14-slim-trixie@"
    "sha256:6d1ef73b35eb9aa9e2e268517bc82e2e8ec7a74dbac397b46c70b020331084d0"
)
URL = f"http://gate:{PORT}"
LABEL = "adam-bench.ledger"
CODE = Path(__file__).resolve().parent
# Without this the host keeps an address on an internal network, and a container there
# reaches whatever listens on every address of the host.
ISOLATED = [
    "--internal",
    "--opt",
    "com.docker.network.bridge.gateway_mode_ipv4=isolated",
    "--opt",
    "com.docker.network.bridge.gateway_mode_ipv6=isolated",
]
STARTS_WITHIN = 60.0


def docker(*words: str) -> str:
    done = subprocess.run(
        ["docker", *words], capture_output=True, text=True, check=False
    )
    if done.returncode != 0:
        raise RunnerError(f"docker {words[0]} {words[1]}: {done.stderr.strip()}")
    return done.stdout.strip()


def labelled(kind: str, label: str) -> list[str]:
    """The containers or networks that carry the label."""
    words = ["ps", "--all"] if kind == "container" else ["network", "ls"]
    return docker(*words, "--quiet", "--filter", f"label={label}").split()


def compose_projects() -> dict[str, str]:
    """The compose project of each container of this machine that is of one."""
    listed = docker(
        "ps",
        "--all",
        "--no-trunc",
        "--format",
        '{{.ID}} {{.Label "com.docker.compose.project"}}',
    )
    split = (line.partition(" ") for line in listed.splitlines())
    return {container: project for container, _, project in split if project}


def remove_projects(wanted: Callable[[str], bool]) -> None:
    for container, project in compose_projects().items():
        if wanted(project):
            docker("rm", "--force", "--volumes", container)


def attached_to(network: str) -> list[str]:
    found = docker("network", "inspect", network, "--format", "{{json .Containers}}")
    return list(json.loads(found) or {})


def remove_network(network: str) -> None:
    """With the compose projects still on it, which only a killed run leaves there.

    A whole project goes: the computer of a task shares the network of another of its
    containers and is not listed here. What is of no project is only disconnected.
    """
    projects = compose_projects()
    on_it = {projects[c] for c in attached_to(network) if c in projects}
    remove_projects(on_it.__contains__)
    for container in attached_to(network):
        docker("network", "disconnect", "--force", network, container)
    docker("network", "rm", network)


def remove_compose(trials: Iterable[str]) -> None:
    """Removes what Harbor's compose projects of the trials left."""
    prefixes = tuple(f"{trial.lower()}__" for trial in trials)
    if not prefixes:
        return
    remove_projects(lambda project: project.startswith(prefixes))
    listed = docker(
        "network",
        "ls",
        "--format",
        '{{.ID}} {{.Label "com.docker.compose.project"}}',
    )
    for line in listed.splitlines():
        network, _, project = line.partition(" ")
        if project.startswith(prefixes):
            remove_network(network)


def short(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:10]


@dataclass
class DockerGate:
    """The gate of one ledger, steered as `Gate` is. Use it in a `with`."""

    ledger_path: Path
    key_file: Path
    total_limit_usd: Usd
    upstream: str
    # An existing network by which the gate goes out; one of its own when not given.
    outside: str | None = None
    # A running container that serves packages, for the tasks that get them.
    mirror: str | None = None

    def __post_init__(self) -> None:
        self.name = f"adam-bench-{short(str(self.ledger_path.resolve()))}"
        self.label = f"{LABEL}={self.name}"
        self.container = f"{self.name}-gate"

    @property
    def ledger(self) -> "DockerGate":
        """The money is counted by the gate, which alone writes the ledger."""
        return self

    def __enter__(self) -> "DockerGate":
        if not self.key_file.is_file():
            raise RunnerError(f"no key file at {self.key_file}")
        folder = self.ledger_path.resolve().parent
        folder.mkdir(parents=True, exist_ok=True)
        # Held so that what another runner of this ledger uses is not swept away.
        self.lock = (folder / f"{self.ledger_path.name}.lock").open("w")
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as error:
            self.lock.close()
            raise RunnerError(
                f"{self.ledger_path}: another runner holds this ledger"
            ) from error
        # Short, as the path of a unix socket has to be.
        self.control = Path(tempfile.mkdtemp(prefix="adam-gate-"))
        # The runner's authority, which the gate's container does not see.
        self.secret = Path(tempfile.mkdtemp(prefix="adam-ca-"))
        try:
            self.sweep()
            self.begin(folder)
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_: object) -> None:
        try:
            self.sweep()
        finally:
            shutil.rmtree(self.control, ignore_errors=True)
            shutil.rmtree(self.secret, ignore_errors=True)
            self.lock.close()

    def sweep(self) -> None:
        for container in labelled("container", self.label):
            docker("rm", "--force", "--volumes", container)
        for network in labelled("network", self.label):
            remove_network(network)

    def begin(self, folder: Path) -> None:
        outside = self.outside
        if outside is None:
            outside = f"{self.name}-out"
            docker("network", "create", "--label", self.label, outside)
        mounts = [
            (self.key_file.resolve(), "/run/gate/key", ",readonly"),
            (folder, "/run/gate/ledger", ""),
            (self.control, "/run/gate/control", ""),
            (CODE, "/app/runner", ",readonly"),
        ]
        words = ["run", "--detach", "--name", self.container, "--label", self.label]
        words += ["--network", outside, "--user", f"{os.getuid()}:{os.getgid()}"]
        words += ["--cap-drop", "ALL", "--security-opt", "no-new-privileges"]
        words += ["--read-only", "--workdir", "/app"]
        # The gate answers on both of its networks and passes nothing between them.
        words += ["--sysctl", "net.ipv4.ip_forward=0"]
        for source, target, options in mounts:
            words += ["--mount", f"type=bind,src={source},dst={target}{options}"]
        words += [IMAGE, "python", "-B", "-m", "runner.gate_service"]
        words += ["--upstream", self.upstream, "--ledger", self.ledger_path.name]
        words += ["--total-limit", repr(float(self.total_limit_usd))]
        docker(*words)
        self.wait()
        self.serve_tls(outside)

    def serve_tls(self, outside: str) -> None:
        """Has the gate listen over TLS too, for Adam's brain, which takes no other."""
        address = docker(
            "inspect",
            self.container,
            "--format",
            f'{{{{(index .NetworkSettings.Networks "{outside}").IPAddress}}}}',
        )
        self.authority = Authority.make(self.secret)
        certificate, key = self.control / "gate.pem", self.control / "gate.key"
        self.authority.issue(address, certificate, key)
        self.ask(do="listen_tls", cert=certificate.name, key=key.name)
        self.tls_url = f"https://{address}:{TLS_PORT}"

    def wait(self) -> None:
        until = time.monotonic() + STARTS_WITHIN
        while True:
            try:
                self.total()
                return
            except OSError:
                state = docker(
                    "inspect", self.container, "--format", "{{.State.Running}}"
                )
                if state != "true" or time.monotonic() > until:
                    said = subprocess.run(
                        ["docker", "logs", self.container],
                        capture_output=True,
                        text=True,
                        check=False,
                    )
                    raise RunnerError(
                        f"the gate did not start: {said.stderr.strip()}"
                    ) from None
                time.sleep(0.2)

    def ask(self, **asked: object) -> dict[str, object]:
        with socket.socket(socket.AF_UNIX) as line:
            line.connect(str(self.control / SOCKET))
            line.sendall(json.dumps(asked).encode() + b"\n")
            with line.makefile("rb") as answered:
                said = answered.readline()
        if not said:
            raise RunnerError("the gate gave no answer")
        answer: dict[str, object] = json.loads(said)
        if "error" in answer:
            raise RunnerError(f"the gate: {answer['error']}")
        return answer

    def open(self, run: RunName, limit_usd: Usd) -> Token:
        answer = self.ask(do="open", run=run, limit_usd=float(limit_usd))
        return Token(str(answer["token"]))

    def close(self, token: Token) -> RunGate:
        answer = self.ask(do="close", token=token)
        return RunGate(
            RunName(str(answer["run"])),
            Usd(float(str(answer["limit_usd"]))),
            refused_for_cost=bool(answer["refused_for_cost"]),
            unanswered=int(str(answer["unanswered"])),
        )

    def spent(self, run: RunName) -> Spent:
        answer = self.ask(do="spent", run=run)
        return Spent(Usd(float(str(answer["cost_usd"]))), int(str(answer["calls"])))

    def total(self) -> Usd:
        return Usd(float(str(self.ask(do="total")["cost_usd"])))

    @contextmanager
    def network(self, run: str, mirror: bool = False) -> Iterator[str]:
        """A network for one run, with the gate on it, for as long as the run lasts."""
        network = f"{self.name}-{short(run)}"
        docker("network", "create", *ISOLATED, "--label", self.label, network)
        try:
            docker("network", "connect", "--alias", "gate", network, self.container)
            if mirror:
                if self.mirror is None:
                    raise RunnerError(f"{run}: there is no package mirror")
                docker("network", "connect", "--alias", "mirror", network, self.mirror)
            yield network
        finally:
            docker("network", "disconnect", "--force", network, self.container)
            remove_network(network)
