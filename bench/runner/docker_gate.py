"""Runs the gate in a container of its own, and gives each run a network with it.

A run's network is internal and the host has no address on it, so that from there
neither the internet nor another port of this machine is reached: only the gate, under
the name `gate`. The gate alone is also on a network that leads out. Its container has
no file or folder of the host: its code is in an image, the key goes to it over its
input and stays in memory, and it counts the money through this process, which writes
the ledger. Everything made here carries one label per ledger, and is removed when the
runner ends, or when it next begins after being killed. The one thing not made here is
a package mirror, which is only connected and disconnected.
"""

import contextlib
import hashlib
import json
import shutil
import ssl
import subprocess
import tempfile
import threading
from collections.abc import Callable, Iterable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from runner import RunnerError
from runner.certs import Authority
from runner.gate import RunGate, Token
from runner.gate_service import PORT, TLS_PORT
from runner.ledger import Ledger, Limit, RunName
from runner.prices import Usd
from runner.wire import Message, Wire, read_line, write_line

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


def gate_image() -> str:
    """The image of this code, built when this machine does not have it."""
    sources = sorted(p for p in CODE.glob("*.py") if not p.name.startswith("test_"))
    held = IMAGE + "".join(
        f"{p.name}\n{p.read_text(encoding='utf-8')}" for p in sources
    )
    tag = f"adam-bench-gate:{short(held)}"
    found = subprocess.run(
        ["docker", "image", "inspect", tag], capture_output=True, check=False
    )
    if found.returncode != 0:
        with tempfile.TemporaryDirectory() as folder:
            (Path(folder) / "runner").mkdir()
            for source in sources:
                shutil.copy(source, Path(folder) / "runner")
            (Path(folder) / "Dockerfile").write_text(
                f"FROM {IMAGE}\nCOPY runner /app/runner\n", encoding="utf-8"
            )
            docker("build", "--load", "--tag", tag, folder)
    return tag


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
        self.process: subprocess.Popen[bytes] | None = None
        self.serving: threading.Thread | None = None

    def __enter__(self) -> "DockerGate":
        if not self.key_file.is_file():
            raise RunnerError(f"no key file at {self.key_file}")
        # Its lock is held for as long as this gate is, so that what another runner of
        # this ledger uses is not swept away.
        self.ledger = Ledger(self.ledger_path)
        # The runner's authority, which the gate's container does not see.
        self.secret = Path(tempfile.mkdtemp(prefix="adam-ca-"))
        self.said = tempfile.TemporaryFile()
        try:
            self.sweep()
            self.begin()
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_: object) -> None:
        try:
            self.sweep()
        finally:
            if self.process:
                self.end(self.process)
                self.process = None
            self.said.close()
            shutil.rmtree(self.secret, ignore_errors=True)
            self.ledger.close()

    def end(self, process: subprocess.Popen[bytes]) -> None:
        assert process.stdin and process.stdout
        # The end of its input, on which the gate ends.
        with contextlib.suppress(OSError):
            process.stdin.close()
        process.wait()
        if self.serving:
            self.serving.join()
            self.serving = None
        process.stdout.close()

    def sweep(self) -> None:
        for container in labelled("container", self.label):
            docker("rm", "--force", "--volumes", container)
        for network in labelled("network", self.label):
            remove_network(network)

    def begin(self) -> None:
        outside = self.outside
        if outside is None:
            outside = f"{self.name}-out"
            docker("network", "create", "--label", self.label, outside)
        words = ["docker", "run", "--interactive", "--sig-proxy=false"]
        words += ["--name", self.container, "--label", self.label]
        # What goes over the input and output is kept by no one.
        words += ["--log-driver", "none", "--network", outside]
        words += ["--user", "65534:65534", "--cap-drop", "ALL"]
        words += ["--security-opt", "no-new-privileges", "--read-only"]
        # The gate answers on both of its networks and passes nothing between them.
        words += ["--sysctl", "net.ipv4.ip_forward=0", "--workdir", "/app"]
        words += [gate_image(), "python", "-B", "-m", "runner.gate_service"]
        words += ["--upstream", self.upstream]
        words += ["--total-limit", repr(float(self.total_limit_usd))]
        # A session of its own: a Ctrl-C at the terminal is for the runner alone.
        self.process = subprocess.Popen(
            words,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.said,
            start_new_session=True,
        )
        self.start()
        self.serve_tls(outside)

    def start(self) -> None:
        """Gives the gate its key and waits until it serves."""
        process = self.process
        assert process and process.stdin and process.stdout
        late = threading.Timer(STARTS_WITHIN, process.kill)
        late.start()
        try:
            write_line(
                process.stdin, {"key": self.key_file.read_text(encoding="utf-8")}
            )
            said = read_line(process.stdout)
        except (OSError, ValueError, RunnerError):
            process.kill()
            process.wait()
            self.said.seek(0)
            said = {"error": self.said.read().decode(errors="replace").strip()}
        finally:
            late.cancel()
        if "ready" not in said:
            raise RunnerError(f"the gate did not start: {said.get('error')}")
        self.wire = Wire(process.stdout, process.stdin)
        self.serving = threading.Thread(
            target=self.wire.serve, args=(self.count,), daemon=True
        )
        self.serving.start()

    def count(self, asked: Message) -> Message:
        """What the gate asks of the ledger. A line is on the disk before the answer."""
        match asked:
            case {
                "do": "reserve",
                "run": str(run),
                "most_usd": float(most),
                "run_limit_usd": float(run_limit),
                "total_limit_usd": float(total_limit),
            }:
                call = self.ledger.reserve(
                    RunName(run), Usd(most), Usd(run_limit), Usd(total_limit)
                )
                if isinstance(call, Limit):
                    return {"refused": call.value}
                return {"call": call}
            case {
                "do": "settle",
                "run": str(run),
                "call": int(call),
                "heard": dict(heard),
            }:
                cost = Usd(float(str(asked["cost_usd"])))
                self.ledger.settle(RunName(run), call, cost, heard)
                return {}
        raise RunnerError(f"the ledger is not asked so: {asked!r}")

    def serve_tls(self, outside: str) -> None:
        """Has the gate listen over TLS too, for Adam's brain, which takes no other."""
        address = docker(
            "inspect",
            self.container,
            "--format",
            f'{{{{(index .NetworkSettings.Networks "{outside}").IPAddress}}}}',
        )
        self.authority = Authority.make(self.secret)
        certificate, key = self.secret / "gate.pem", self.secret / "gate.key"
        self.authority.issue(address, certificate, key)
        pem = certificate.read_text() + key.read_text()
        key.unlink()
        self.ask(do="listen_tls", pem=pem)
        self.tls_url = f"https://{address}:{TLS_PORT}"

    def reach(self) -> tuple[str, ssl.SSLContext]:
        """The gate's address as this machine reaches it, and what to trust there."""
        trusted = ssl.create_default_context(cafile=self.authority.certificate)
        return self.tls_url, trusted

    def ask(self, **asked: object) -> Message:
        try:
            return self.wire.ask(**asked)
        except RunnerError as error:
            raise RunnerError(f"the gate: {error}") from error

    def open(self, run: RunName, limit_usd: Usd) -> Token:
        answer = self.ask(do="open", run=run, limit_usd=float(limit_usd))
        return Token(str(answer["token"]))

    def close(self, token: Token) -> RunGate:
        answer = self.ask(do="close", token=token)
        return RunGate(
            RunName(str(answer["run"])),
            Usd(float(str(answer["limit_usd"]))),
            refused_for_cost=bool(answer["refused_for_cost"]),
            refused_for_budget=answer["refused_for_budget"] is True,
            provider_failed=answer["provider_failed"] is True,
            answered=int(str(answer["answered"])),
            errors=int(str(answer["errors"])),
            said=str(answer["said"]),
        )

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
