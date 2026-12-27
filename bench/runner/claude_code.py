"""Claude Code as Harbor runs it for the comparison, in the computer of the task.

One exact version, a clean home of a user who is not root, no web, every model setting
on the one model, and its requests sent to the gate. In a task of the kind broken off
and resumed it is killed once and started again in the same session.
"""

import asyncio
import json
import shlex
import uuid
from collections.abc import Iterable, Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from harbor.agents.base import BaseAgent
from harbor.agents.capabilities import AgentCapabilities
from harbor.agents.installed.base import NonZeroAgentExitCodeError
from harbor.environments.base import BaseEnvironment
from harbor.models.agent.context import AgentContext
from harbor.models.task.config import MCPServerConfig

from runner.prices import EFFORT, MAX_ANSWER_TOKENS, WINDOW_TOKENS
from runner.trial import KILL_AFTER_MARK

BINARY = "/opt/claude/claude"
USER = "agent"
HOME = f"/home/{USER}"
MCP_CONFIG = f"{HOME}/mcp.json"
RULES = f"{HOME}/.claude/CLAUDE.md"
LOG = "/logs/agent/claude.jsonl"
# Written when the first session ends, so that the one who waits to kill it stops.
ENDED = "/logs/agent/ended"
RESTART_AFTER = 10

# Run as root: the user the agent runs as, who owns the work and may use sudo.
PREPARE = f"""
set -e
id {USER} >/dev/null 2>&1 || useradd -m -s /bin/bash {USER}
echo '{USER} ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/{USER}
mkdir -p /opt/claude
for folder in "$WORK" /target /logs/agent; do
    mkdir -p "$folder" && chown -R {USER}: "$folder"
done
"""

# What an agent's computer is, read the same way for both agents and kept with the run.
CONDITIONS = """
cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory.min /sys/fs/cgroup/cpu.max
ls /sys/class/net
id -un
df --output=size / | tail -n 1
"""

# Run beside the agent, as its user: root in a container may not see which program
# another user's process runs. It waits until a command of the agent with the mark
# runs, or the time is up, and then kills the agent's own processes and no others. With
# the mark it first waits, and does nothing when the agent has ended meanwhile.
KILL = f"""
agent() {{ [ "$(readlink "$1/exe")" = {BINARY} ]; }}
running() {{ for p in /proc/[0-9]*; do agent "$p" && return 0; done; return 1; }}
started_by_agent() {{
    local id=${{1#/proc/}}
    while id=$(grep -s '^PPid:' "/proc/$id/status" | cut -f2); [ "${{id:-0}}" -gt 1 ]
    do agent "/proc/$id" && return 0; done
    return 1
}}
end=$(($(date +%s) + LATEST))
until running; do
    [ -e "$ENDED" ] && exit 0
    sleep 0.1; [ "$(date +%s)" -lt "$end" ] || exit 0
done
why=time
while [ "$(date +%s)" -lt "$end" ]; do
    running || exit 0
    for p in /proc/[0-9]*; do
        agent "$p" && continue
        case "$(tr '\\0' ' ' 2>/dev/null < "$p/cmdline")" in
            *"$MARK"*) started_by_agent "$p" && {{ why=mark; break 2; }} ;;
        esac
    done
    sleep 0.2
done
[ "$why" = mark ] && sleep "$AFTER"
running || exit 0
for p in /proc/[0-9]*; do agent "$p" && kill -9 "${{p#/proc/}}"; done
echo "$why"
"""


def environment_of(model: str, gate_url: str) -> dict[str, str]:
    """The environment of Claude Code, every model setting naming the one model."""
    return {
        "ANTHROPIC_BASE_URL": gate_url,
        # The gate holds the real key and takes no other.
        "ANTHROPIC_API_KEY": "held-by-the-gate",
        "ANTHROPIC_MODEL": model,
        "ANTHROPIC_DEFAULT_HAIKU_MODEL": model,
        "ANTHROPIC_DEFAULT_SONNET_MODEL": model,
        "ANTHROPIC_DEFAULT_OPUS_MODEL": model,
        "CLAUDE_CODE_SUBAGENT_MODEL": model,
        "CLAUDE_CODE_SUBAGENT_MODEL_FORCE": "1",
        "CLAUDE_CODE_EXTRA_BODY": json.dumps(
            {"provider": {"only": ["Anthropic"], "allow_fallbacks": False}}
        ),
        "CLAUDE_CODE_MAX_OUTPUT_TOKENS": str(MAX_ANSWER_TOKENS),
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW": str(WINDOW_TOKENS),
        "CLAUDE_CODE_EFFORT_LEVEL": EFFORT,
        "FORCE_PROMPT_CACHING_5M": "1",
        "DISABLE_AUTOUPDATER": "1",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
    }


def mcp_config(servers: Iterable[MCPServerConfig]) -> dict[str, Any]:
    kinds = {"streamable-http": "http", "sse": "sse"}
    found: dict[str, Any] = {}
    for server in servers:
        if server.transport == "stdio":
            found[server.name] = {"command": server.command, "args": server.args}
        else:
            found[server.name] = {"type": kinds[server.transport], "url": server.url}
    return {"mcpServers": found}


def command(
    instruction: str | None, model: str, session: str, *, mcp: bool
) -> list[str]:
    """The command that begins a session, or without an instruction goes on with it."""
    words = [BINARY, "-p"]
    if instruction is None:
        # Only with its input a stream does Claude Code go on without a new
        # instruction: CLAUDE_CODE_RESUME_INTERRUPTED_TURN runs the turn again.
        words += ["--resume", session, "--input-format", "stream-json"]
    else:
        words += [instruction, "--session-id", session]
    words += ["--model", model, "--permission-mode", "bypassPermissions"]
    words += ["--output-format", "stream-json", "--verbose"]
    words += ["--disallowedTools", "WebSearch,WebFetch"]
    if mcp:
        words += ["--mcp-config", MCP_CONFIG, "--strict-mcp-config"]
    return words


@dataclass(frozen=True)
class Settings:
    """What the runner tells the agent of one run, as one argument of Harbor."""

    binary: str
    version: str
    model: str
    gate_url: str
    house_rules: str | None = None
    kill_mark: str | None = None
    # Seconds after which it is killed when the mark has not appeared.
    kill_latest: int = 0


class ClaudeCode(BaseAgent):
    # Without this Harbor refuses a task that has a tool server.
    capabilities = AgentCapabilities(mcp_servers=True)

    def __init__(
        self,
        *args: Any,  # noqa: ANN401
        settings: Mapping[str, Any],
        **kwargs: Any,  # noqa: ANN401
    ) -> None:
        super().__init__(*args, **kwargs)
        self.settings = Settings(**settings)

    @staticmethod
    def name() -> str:
        return "comparison-claude-code"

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
        await environment.upload_file(Path(self.settings.binary), BINARY)
        await self.script(environment, f"chmod 755 {BINARY}")
        files: list[tuple[str, str]] = []
        if self.mcp_servers:
            files.append((MCP_CONFIG, json.dumps(mcp_config(self.mcp_servers))))
        if self.settings.house_rules:
            files.append(
                (RULES, Path(self.settings.house_rules).read_text(encoding="utf-8"))
            )
        for path, content in files:
            local = self.logs_dir / Path(path).name
            local.write_text(content, encoding="utf-8")
            await self.script(
                environment, f"mkdir -p {shlex.quote(str(Path(path).parent))}"
            )
            await environment.upload_file(local, path)
        await self.script(environment, f"chown -R {USER}: {HOME}")

    async def claude(
        self,
        environment: BaseEnvironment,
        words: list[str],
        env: Mapping[str, str],
    ) -> int:
        # Appended, so that a resumed session adds to the log of the first.
        line = f"{shlex.join(words)} < /dev/null >> {LOG} 2>&1"
        line += f"; code=$?; touch {ENDED}; exit $code"
        done = await environment.exec(line, user=USER, env=dict(env))
        return done.return_code

    async def run(
        self,
        instruction: str,
        environment: BaseEnvironment,
        context: AgentContext,
    ) -> None:
        session = str(uuid.uuid4())
        env = environment_of(self.settings.model, self.settings.gate_url)
        mcp = bool(self.mcp_servers)
        context.metadata = {
            "computer": await self.script(environment, CONDITIONS, USER)
        }
        first = command(instruction, self.settings.model, session, mcp=mcp)
        if self.settings.kill_mark is None:
            code = await self.claude(environment, first, env)
        else:
            running = asyncio.create_task(self.claude(environment, first, env))
            killed = await self.script(
                environment,
                KILL,
                USER,
                ENDED=ENDED,
                MARK=self.settings.kill_mark,
                LATEST=str(self.settings.kill_latest),
                AFTER=str(KILL_AFTER_MARK),
            )
            code = await running
            context.metadata["killed_at"] = killed or None
            if killed:
                await asyncio.sleep(RESTART_AFTER)
                env = env | {"CLAUDE_CODE_RESUME_INTERRUPTED_TURN": "1"}
                again = command(None, self.settings.model, session, mcp=mcp)
                code = await self.claude(environment, again, env)
        if code != 0:
            raise NonZeroAgentExitCodeError(f"claude ended with {code}")
