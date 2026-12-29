"""Tests of what Adam is given, and of how the runner waits for it."""

import json
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from dataclasses import asdict
from pathlib import Path
from unittest import mock

from harbor.agents.installed.base import NonZeroAgentExitCodeError

from runner.adam import (
    READY_LOOKS,
    WATCH,
    Adam,
    Settings,
    finished,
    spec_of,
    task_container,
)
from runner.claude_code import environment_of
from runner.prices import HAIKU_5_5

GATE = "https://10.0.0.1:8443/a-token"


class SpecTest(unittest.TestCase):
    def setUp(self) -> None:
        settings = Settings("/i", "v", HAIKU_5_5.model, GATE, "/a", "l")
        self.spec = json.loads(
            json.dumps(
                spec_of(settings, "/app", "10.0.0.2:9100", {"t": "http://h:1/mcp"})
            )
        )
        self.plugins = {plugin["name"]: plugin for plugin in self.spec["plugins"]}

    def test_the_brain_has_the_window_and_the_answer_of_claude_code(self) -> None:
        model = self.plugins["llm"]["brain"]["settings"]["models"][0]
        claude = environment_of(HAIKU_5_5.model, GATE)

        self.assertEqual(model["name"], claude["ANTHROPIC_MODEL"])
        self.assertEqual(
            str(model["window_tokens"]), claude["CLAUDE_CODE_AUTO_COMPACT_WINDOW"]
        )
        self.assertEqual(
            str(model["max_answer_tokens"]), claude["CLAUDE_CODE_MAX_OUTPUT_TOKENS"]
        )

    def test_each_box_reaches_its_one_server(self) -> None:
        hosts = {n: p["box"]["hosts"] for n, p in self.plugins.items()}
        self.assertEqual(
            hosts,
            {"llm": ["10.0.0.1:8443"], "desk": ["10.0.0.2:9100"], "t": ["h:1"]},
        )
        self.assertEqual(
            {r["connection"] for r in self.spec["routes"]} - {"host"},
            {
                "desk",
                "t",
            },
        )


class ReadyTest(unittest.IsolatedAsyncioTestCase):
    async def test_it_waits_until_every_plugin_runs(self) -> None:
        spec = {"plugins": [{"name": "llm"}, {"name": "desk"}]}
        body = mock.Mock()
        both = ["plugin llm: running ", "plugin desk: running "]
        ended = ["plugin llm: running ", "plugin desk: not running its socket closed"]
        body.status.side_effect = [[], both, ended, *[both] * READY_LOOKS]

        with mock.patch("asyncio.sleep"):
            await Adam.ready(mock.Mock(), body, spec)

        self.assertEqual(body.status.call_count, 3 + READY_LOOKS)


class FinishedTest(unittest.TestCase):
    def test_a_command_left_running_does_not_keep_the_run_from_its_end(self) -> None:
        waits, works = "brain llm: idle ", "brain llm: working "
        left = "open action k-1"

        self.assertTrue(finished([waits, left]))
        self.assertTrue(finished(["idle", waits]))
        self.assertFalse(finished([works, left]))
        self.assertFalse(finished([waits]))


class DoneTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        settings = Settings("/i", "v", HAIKU_5_5.model, GATE, "/a", "l")
        self.agent = Adam(logs_dir=Path(tempfile.mkdtemp()), settings=asdict(settings))
        self.addCleanup(shutil.rmtree, self.agent.logs_dir)

    async def test_a_brain_that_gave_up_fails_a_run_though_the_body_is_idle(
        self,
    ) -> None:
        body = mock.Mock()
        body.status.return_value = ["idle", "brain llm: stuck refused"]

        with self.assertRaisesRegex(NonZeroAgentExitCodeError, "stuck refused"):
            await self.agent.done(body)

    def test_it_counts_the_actions_still_open_at_the_end(self) -> None:
        body = mock.Mock()
        body.status.return_value = ["open action k-1", "open action k-2"]
        body.events.return_value = ""
        body.home = self.agent.logs_dir / "home"
        body.home.mkdir()
        (body.home / "run.log").touch()
        body.logs = body.home / "none"

        self.assertEqual(self.agent.keep(body), 2)
        body.status.return_value = []
        self.assertIsNone(self.agent.keep(body))


class TaskContainerTest(unittest.TestCase):
    def test_it_is_the_tasks_service_of_the_project_not_the_hostnames(self) -> None:
        answers = ["run-1", "the-task"]
        with mock.patch("runner.adam.docker", side_effect=answers) as docker:
            found = task_container("the-sidecar")

        self.assertEqual(found, ("the-task", "run-1"))
        self.assertEqual(docker.call_args_list[0].args[1], "the-sidecar")
        self.assertIn("label=com.docker.compose.service=main", docker.call_args.args)


class WatchTest(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.folder)

    def watch(self, latest: int, after: float = 0) -> str:
        env = os.environ | {
            "ENDED": str(self.folder / "ended"),
            "MARK": f"mark-of-{self.folder.name}",
            "LATEST": str(latest),
            "AFTER": str(after),
        }
        words = ["sh", "-c", WATCH]
        done = subprocess.run(
            words, env=env, capture_output=True, text=True, check=True
        )
        return done.stdout.strip()

    def test_it_sees_a_command_with_the_mark(self) -> None:
        mark = f"mark-of-{self.folder.name}"
        running = subprocess.Popen(["sh", "-c", "sleep 30; true", mark])
        self.addCleanup(running.wait)
        self.addCleanup(running.kill)

        self.assertEqual(self.watch(20), "mark")

    def test_it_says_the_mark_only_after_the_wait(self) -> None:
        mark = f"mark-of-{self.folder.name}"
        running = subprocess.Popen(["sh", "-c", "sleep 30; true", mark])
        self.addCleanup(running.wait)
        self.addCleanup(running.kill)
        began = time.monotonic()

        self.assertEqual(self.watch(20, after=2), "mark")

        self.assertGreaterEqual(time.monotonic() - began, 2)

    def test_without_the_mark_it_waits_the_time_out(self) -> None:
        self.assertEqual(self.watch(1), "time")

    def test_it_says_nothing_of_an_agent_that_ended(self) -> None:
        (self.folder / "ended").touch()
        self.assertEqual(self.watch(20), "")


if __name__ == "__main__":
    unittest.main()
