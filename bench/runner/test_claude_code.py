import contextlib
import json
import os
import shutil
import signal
import subprocess
import tempfile
import unittest
from pathlib import Path

from harbor.models.task.config import MCPServerConfig

from runner.claude_code import (
    BINARY,
    KILL,
    MCP_CONFIG,
    ClaudeCode,
    command,
    environment_of,
    mcp_config,
)

MODEL = "a/model-1"


def end_group(leader: int) -> None:
    with contextlib.suppress(ProcessLookupError):
        os.killpg(leader, signal.SIGKILL)


class CommandTest(unittest.TestCase):
    def test_a_new_session_carries_the_instruction_and_no_web(self) -> None:
        words = command("do it", MODEL, "s1", mcp=False)

        self.assertEqual(words[1:5], ["-p", "do it", "--session-id", "s1"])
        self.assertIn("bypassPermissions", words)
        self.assertIn("WebSearch,WebFetch", words)
        self.assertNotIn(MCP_CONFIG, words)

    def test_a_resumed_session_is_given_no_instruction(self) -> None:
        words = command(None, MODEL, "s1", mcp=True)

        self.assertEqual(words[1:4], ["-p", "--resume", "s1"])
        self.assertIn(MCP_CONFIG, words)


class EnvironmentTest(unittest.TestCase):
    def test_every_model_setting_names_the_one_model(self) -> None:
        env = environment_of(MODEL, "http://gate/token")

        models = {name for name in env if name.endswith("_MODEL")}
        self.assertEqual({env[name] for name in models}, {MODEL})
        self.assertEqual(env["ANTHROPIC_BASE_URL"], "http://gate/token")
        provider = json.loads(env["CLAUDE_CODE_EXTRA_BODY"])["provider"]
        self.assertEqual(
            provider, {"only": ["google-vertex"], "allow_fallbacks": False}
        )


class McpConfigTest(unittest.TestCase):
    def test_harbor_is_told_that_the_agent_takes_tool_servers(self) -> None:
        self.assertTrue(ClaudeCode.capabilities.mcp_servers)

    def test_a_server_over_http_is_named_by_its_address(self) -> None:
        server = MCPServerConfig(
            name="tools", transport="streamable-http", url="http://toolserver:8000/mcp"
        )

        found = mcp_config([server])

        self.assertEqual(
            found["mcpServers"]["tools"],
            {"type": "http", "url": "http://toolserver:8000/mcp"},
        )


class KillTest(unittest.TestCase):
    """The script run on this machine, with a copy of the shell as the agent."""

    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        folder = Path(temporary.name).resolve()
        self.agent = folder / "claude"
        shutil.copy(Path("/bin/bash").resolve(), self.agent)
        self.ended = folder / "ended"
        self.mark = f"mark-{folder.name}"

    def kill(self, latest: int, after: float = 0, at_the_wait: str = "") -> str:
        """`at_the_wait` is run when the script begins the wait of `after`."""
        env = os.environ | {
            "MARK": self.mark,
            "LATEST": str(latest),
            "ENDED": str(self.ended),
            "AFTER": str(after),
        }
        script = KILL.replace(BINARY, str(self.agent))
        if at_the_wait:
            # A wait by the clock proves nothing: one look through the processes of a
            # busy machine can take as long.
            waits = f'[ "$1" = "$AFTER" ] && {{ {at_the_wait}; }}'
            script = f'sleep() {{ {waits}; command sleep "$1"; }}\n{script}'
        done = subprocess.run(
            ["bash", "-c", script],
            env=env,
            capture_output=True,
            text=True,
            check=True,
            timeout=90,
        )
        return done.stdout.strip()

    def start(self, work: str) -> subprocess.Popen[bytes]:
        # The second command keeps the shell from becoming its last one. It lives far
        # longer than the script needs to look through a busy machine's processes, and
        # what it started is ended with its group.
        words = [str(self.agent), "-c", f"{work}; true"]
        started = subprocess.Popen(words, start_new_session=True)
        self.addCleanup(started.wait)
        self.addCleanup(end_group, started.pid)
        return started

    def test_the_agent_is_killed_when_its_command_shows_the_mark(self) -> None:
        agent = self.start(f"bash -c 'sleep 60; true' {self.mark}")

        self.assertEqual(self.kill(60), "mark")
        self.assertEqual(agent.wait(5), -9)

    def test_the_kill_waits_after_the_mark(self) -> None:
        agent = self.start(f"bash -c 'sleep 60; true' {self.mark}")
        waited = self.ended.with_name("waited")

        said = self.kill(60, after=2, at_the_wait=f'echo "$1" > {waited}')

        self.assertEqual(said, "mark")
        self.assertEqual(waited.read_text().strip(), "2")
        self.assertEqual(agent.wait(5), -9)

    def test_an_agent_that_ends_within_the_wait_is_not_killed(self) -> None:
        agent = self.start(f"bash -c 'sleep 60; true' {self.mark}")

        said = self.kill(60, after=2, at_the_wait=f"kill -TERM {agent.pid}")

        self.assertEqual(said, "")
        self.assertEqual(agent.wait(5), -15)

    def test_without_the_mark_it_is_killed_when_the_time_is_up(self) -> None:
        agent = self.start("sleep 60")

        self.assertEqual(self.kill(1), "time")
        self.assertEqual(agent.wait(5), -9)

    def test_an_agent_that_has_ended_is_not_waited_for(self) -> None:
        self.ended.touch()

        self.assertEqual(self.kill(20), "")


if __name__ == "__main__":
    unittest.main()
