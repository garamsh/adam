"""Adam as Harbor runs it for the comparison: its body on this machine, one computer.

The body is as a person installs it. Its MICA connection reaches the task's computer
through the door, its brain asks the model through the gate, and a tool server of the
task is reached by the words of `docker exec`. None of its boxes holds a key: the gate
has it. In a task of the kind broken off and resumed the body is killed once and started
again.
"""

import asyncio
import contextlib
import secrets
import shutil
import ssl
import tempfile
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, datetime
from pathlib import Path
from typing import Any
from urllib.parse import urlsplit

from harbor.agents.base import BaseAgent
from harbor.agents.capabilities import AgentCapabilities
from harbor.agents.installed.base import NonZeroAgentExitCodeError
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
from harbor.models.task.config import MCPServerConfig

from runner.body import Body
from runner.certs import Authority
from runner.claude_code import CONDITIONS, ENDED, PREPARE, RESTART_AFTER, USER
from runner.docker_gate import docker
from runner.door import Door, DoorServer, docker_computer
from runner.prices import HAIKU_5_5, MAX_ANSWER_TOKENS, WINDOW_TOKENS
from runner.relay import TO_PORT, Relay, Target
from runner.trial import KILL_AFTER_MARK, WAITED_FROM

NAMESPACE, SANDBOX = "bench", "task"
# The gateway holds no secret for a bare address: the door has a name in Adam's body.
DOOR_HOST = "door.adam-bench.test"
COMPOSE = "com.docker.compose"
READY_WITHIN = 120.0
# A plugin that ends as soon as it has started runs for a moment too: each has to be
# seen running this many times in a row.
READY_LOOKS = 10
# The name Harbor gives the service of the task's own computer.
TASK_SERVICE = "main"
LOOK_EVERY = 2.0
# How long a brain may wait, without a break, for the actions it has open.
WAIT_AT_MOST = 600.0
# Far above what a run may spend: the gate holds the limit, the same for both agents.
MOST_STEPS = 1000
MOST_MICRO_USD = 1_000_000_000

# Run beside the agent, as its user. It waits until a command of that user with the mark
# runs, or the time is up, and says which; nothing when the agent ended before. With the
# mark it says so only after the wait that Claude Code is given too.
WATCH = """
end=$(($(date +%s) + LATEST))
while [ "$(date +%s)" -lt "$end" ]; do
    [ -e "$ENDED" ] && exit 0
    for p in /proc/[0-9]*; do
        [ -O "$p" ] && [ "${p#/proc/}" != "$$" ] || continue
        case "$(tr '\\0' ' ' 2>/dev/null < "$p/cmdline")" in
            *"$MARK"*) sleep "$AFTER"; [ -e "$ENDED" ] || echo mark; exit 0 ;;
        esac
    done
    sleep 0.2
done
echo time
"""


@dataclass(frozen=True)
class Settings:
    """What the runner tells the agent of one run, as one argument of Harbor."""

    install: str
    version: str
    model: str
    # The run's address at the gate, over TLS.
    gate_url: str
    # The folder of the runner's authority.
    authority: str
    # The label of what the runner removes when it ends.
    label: str
    house_rules: str | None = None
    kill_mark: str | None = None
    kill_latest: int = 0


def instructions(rules: str, work: str) -> str:
    return f"{rules}\n\nThe work is in the folder {work}.".strip()


def spec_of(
    settings: Settings,
    work: str,
    door: str,
    servers: Mapping[str, str],
) -> dict[str, object]:
    """The body of one run. `door` and the servers' `host:port` are what boxes reach."""
    gate = urlsplit(settings.gate_url).netloc
    million = 1_000_000
    price = {
        "input": round(HAIKU_5_5.input * million),
        "cache_write": round(HAIKU_5_5.cache_write_5m * million),
        "cache_read": round(HAIKU_5_5.cache_read * million),
        "output": round(HAIKU_5_5.output * million),
    }
    rules = ""
    if settings.house_rules:
        rules = Path(settings.house_rules).read_text(encoding="utf-8")
    model = {
        "provider": "anthropic",
        "name": settings.model,
        "window_tokens": WINDOW_TOKENS,
        "max_answer_tokens": MAX_ANSWER_TOKENS,
        "price": price,
    }
    brain = {
        "instructions": instructions(rules, work),
        "models": [model],
        "limits": {"max_steps": MOST_STEPS, "max_cost_microusd": MOST_MICRO_USD},
    }
    token = {"name": "node", "hosts": [door], "placeholder": "held-by-the-gateway-0"}
    plugins: list[dict[str, object]] = [
        {
            "name": "llm",
            "program": {"path": "adam-brain-llm"},
            "box": {"hosts": [gate], "private_hosts": [gate]},
            "settings": {"base_url": settings.gate_url},
            "brain": {"key": "model", "settings": brain},
        },
        {
            "name": "desk",
            "program": {"path": "adam-mica"},
            "box": {"hosts": [door], "private_hosts": [door], "secrets": [token]},
            "settings": {
                "url": f"https://{door}",
                "namespace": NAMESPACE,
                "sandbox": SANDBOX,
                "secret": "node",
                "folder": work,
                "state": f"/home/{USER}/.adam",
            },
            "connection": {},
        },
    ]
    routes: list[dict[str, object]] = [
        {"connection": "host", "brain": "llm", "trusted_sources": ["person"]},
        {"connection": "desk", "brain": "llm"},
    ]
    for name, url in servers.items():
        host = urlsplit(url).netloc
        plugins.append(
            {
                "name": name,
                "program": {"path": "adam-tools"},
                "box": {"hosts": [host], "private_hosts": [host]},
                "settings": {"url": url},
                "connection": {},
            }
        )
        routes.append({"connection": name, "brain": "llm"})
    return {"name": "bot", "plugins": plugins, "routes": routes}


def waited_for(lines: Sequence[str]) -> frozenset[str]:
    """The open actions that the brain waits for, by the lines of `adam status`."""
    if not any(x.startswith("brain llm: idle") for x in lines):
        return frozenset()
    return frozenset(x for x in lines if x.startswith("open action "))


def task_container(hostname: str) -> tuple[str, str]:
    """The container of the task's computer, and the compose project of its run.

    The task's hostname is not its own: where Harbor holds the run's network in a
    container beside the task, the two share that one's.
    """
    label = '{{index .Config.Labels "com.docker.compose.project"}}'
    project = docker("inspect", hostname, "--format", label)
    found = ["ps", "--quiet", "--no-trunc"]
    found += ["--filter", f"label={COMPOSE}.project={project}"]
    found += ["--filter", f"label={COMPOSE}.service={TASK_SERVICE}"]
    containers = docker(*found).split()
    if len(containers) != 1:
        raise RuntimeError(f"{len(containers)} containers of the task in {project}")
    return containers[0], project


class Adam(BaseAgent):
    capabilities = AgentCapabilities(mcp_servers=True)

    def __init__(
        self,
        *args: Any,  # noqa: ANN401
        settings: Mapping[str, Any],
        **kwargs: Any,  # noqa: ANN401
    ) -> None:
        super().__init__(*args, **kwargs)
        self.settings = Settings(**settings)
        self.clock: Callable[[], float] = time.monotonic

    @staticmethod
    def name() -> str:
        return "comparison-adam"

    def version(self) -> str:
        return self.settings.version

    async def script(
        self,
        environment: BaseEnvironment,
        text: str,
        user: str = "root",
        **env: str,
    ) -> str:
        done = await environment.exec(text, user=user, env=env)
        if done.return_code != 0:
            raise RuntimeError(f"a script failed: {done.stdout}{done.stderr}")
        return (done.stdout or "").strip()

    async def setup(self, environment: BaseEnvironment) -> None:
        work = await self.script(environment, "pwd")
        await self.script(environment, PREPARE, WORK=work)

    def targets(
        self, project: str, servers: Sequence[MCPServerConfig], door: int
    ) -> dict[str, Target]:
        """The door, and each tool server of the task by the words that reach it."""
        targets: dict[str, Target] = {"door": door}
        for server in servers:
            url = urlsplit(server.url or "")
            found = ["ps", "--quiet", "--filter", f"label={COMPOSE}.project={project}"]
            found += ["--filter", f"label={COMPOSE}.service={url.hostname}"]
            other = docker(*found)
            if not other:
                raise RuntimeError(f"no container of the tool server {url.hostname}")
            relayed = ["docker", "exec", "-i", other, "python", "-c", TO_PORT]
            targets[server.name] = [*relayed, str(url.port or 80)]
        return targets

    async def ready(self, body: Body, spec: Mapping[str, Any]) -> None:
        """Waits until every plugin of the spec runs: a body answers before that."""
        wanted = [f"plugin {plugin['name']}: running" for plugin in spec["plugins"]]
        until = time.monotonic() + READY_WITHIN
        seen = 0
        while True:
            lines = await asyncio.to_thread(body.status)
            running = all(any(x.startswith(w) for x in lines) for w in wanted)
            seen = seen + 1 if running else 0
            if seen >= READY_LOOKS:
                return
            if not body.running() or time.monotonic() > until:
                said = [x for x in lines if x.startswith("plugin ")]
                reason = "; ".join(["the body did not start", *said])
                raise NonZeroAgentExitCodeError(reason)
            await asyncio.sleep(0.2)

    async def done(self, body: Body, metadata: dict[str, Any]) -> None:
        """Waits until the body has nothing left to do. Raises when it cannot.

        A brain that waits for open actions is waited for, `WAIT_AT_MOST` without a
        break. While it waits, the metadata says since when, so that a run that is over
        in such a wait, by this or by the task's time limit, is timed to its start.
        """
        awaited: frozenset[str] = frozenset()
        since = 0.0
        while True:
            lines = await asyncio.to_thread(body.status)
            # First, since a brain that gave its task up leaves the body idle.
            if stuck := [x for x in lines if x.startswith("brain llm: stuck")]:
                metadata.pop(WAITED_FROM, None)
                raise NonZeroAgentExitCodeError(stuck[0])
            if "idle" in lines:
                metadata.pop(WAITED_FROM, None)
                return
            # A body that gave no answer says nothing of the wait.
            if lines:
                found = waited_for(lines)
                # An action that ended has woken the brain, seen at work or not.
                if found != awaited:
                    awaited, since = found, self.clock()
                    metadata.pop(WAITED_FROM, None)
                    if awaited:
                        metadata[WAITED_FROM] = datetime.now(UTC).isoformat()
                if awaited and self.clock() - since >= WAIT_AT_MOST:
                    return
            if not body.running():
                metadata.pop(WAITED_FROM, None)
                raise NonZeroAgentExitCodeError("adam run ended")
            await asyncio.sleep(LOOK_EVERY)

    async def work(
        self,
        environment: BaseEnvironment,
        body: Body,
        spec: Mapping[str, object],
        instruction: str,
        metadata: dict[str, Any],
    ) -> None:
        """Gives the instruction and waits it out, and says what the body was killed
        at."""
        body.start(spec)
        await self.ready(body, spec)
        said = await asyncio.to_thread(body.say, instruction)
        if said.returncode != 0:
            raise NonZeroAgentExitCodeError(f"adam say: {said.stderr.strip()}")
        metadata["killed_at"] = None
        if self.settings.kill_mark is None:
            await self.done(body, metadata)
            return
        watching = asyncio.create_task(
            self.script(
                environment,
                WATCH,
                USER,
                ENDED=ENDED,
                MARK=self.settings.kill_mark,
                LATEST=str(self.settings.kill_latest),
                AFTER=str(KILL_AFTER_MARK),
            )
        )
        finishing = asyncio.create_task(self.done(body, metadata))
        try:
            await asyncio.wait(
                {watching, finishing}, return_when=asyncio.FIRST_COMPLETED
            )
            if finishing.done():
                await self.script(environment, f"touch {ENDED}")
                await watching
                finishing.result()
                return
        finally:
            # At the task's time limit too: neither may look at the body after it.
            if not finishing.done():
                finishing.cancel()
        metadata["killed_at"] = watching.result()
        # The wait that the kill cuts is not the one the run is over in.
        metadata.pop(WAITED_FROM, None)
        await asyncio.to_thread(body.kill)
        await asyncio.sleep(RESTART_AFTER)
        body.start(spec)
        await self.ready(body, spec)
        await self.done(body, metadata)

    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        settings = self.settings
        work = await self.script(environment, "pwd")
        context.metadata = {
            "computer": await self.script(environment, CONDITIONS, USER)
        }
        hostname = await self.script(environment, "cat /etc/hostname")
        container, project = await asyncio.to_thread(task_container, hostname)
        # Short, as the paths of the body's sockets have to be.
        home = Path(tempfile.mkdtemp(prefix="adam-", dir="/tmp"))
        try:
            authority = Authority(Path(settings.authority))
            token = secrets.token_urlsafe(24)
            (home / "model").write_text("held-by-the-gate", encoding="utf-8")
            (home / "node").write_text(token, encoding="utf-8")
            door = Door(docker_computer(container, USER), NAMESPACE, SANDBOX, token)
            server = DoorServer(door)
            try:
                targets = self.targets(project, self.mcp_servers, server.server_port)
                name = f"adam-bench-relay-{secrets.token_hex(6)}"
                with Relay(name, settings.label, targets) as relay:
                    certificate, key = home / "door.pem", home / "door.key"
                    authority.issue(DOOR_HOST, certificate, key)
                    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
                    tls.load_cert_chain(certificate, key)
                    server.context = tls
                    servers = {
                        s.name: f"http://{relay.at(s.name)}{urlsplit(s.url or '').path}"
                        for s in self.mcp_servers
                    }
                    port = relay.at("door").rpartition(":")[2]
                    spec = spec_of(settings, work, f"{DOOR_HOST}:{port}", servers)
                    keys = {"model": home / "model", "node": home / "node"}
                    body = Body(
                        Path(settings.install),
                        home,
                        authority.bundle,
                        keys,
                        names={DOOR_HOST: relay.address},
                    )
                    try:
                        await self.work(
                            environment, body, spec, instruction, context.metadata
                        )
                    finally:
                        left = self.keep(body)
                        if left is not None:
                            context.metadata["open_actions"] = left
            finally:
                server.shutdown()
                server.server_close()
        finally:
            shutil.rmtree(home, ignore_errors=True)

    def keep(self, body: Body) -> int | None:
        """What the body said of the run, and then its end.

        Returns how many actions were still open: a run that Claude Code would have
        waited out has one. None when the body did not say.
        """
        left = None
        with contextlib.suppress(OSError):
            if body.running():
                if lines := body.status():
                    left = sum(x.startswith("open action ") for x in lines)
                (self.logs_dir / "events.txt").write_text(body.events())
            if body.logs.is_dir():
                shutil.copytree(body.logs, self.logs_dir / "body", dirs_exist_ok=True)
            shutil.copy(body.home / "run.log", self.logs_dir / "run.log")
        body.kill()
        return left
