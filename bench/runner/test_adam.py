"""Tests of what Adam is given, and of how the runner waits for it."""

import asyncio
import json
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from collections.abc import Sequence
from dataclasses import asdict
from pathlib import Path
from unittest import mock

from harbor.agents.installed.base import NonZeroAgentExitCodeError

from runner.adam import (
    LOOK_EVERY,
    READY_LOOKS,
    WAIT_AT_MOST,
    WATCH,
    Adam,
    Settings,
    spec_of,
    task_container,
    waited_for,
)
from runner.claude_code import environment_of
from runner.prices import HAIKU_5_5
from runner.trial import WAITED_FROM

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


WAITS, WORKS = "brain llm: idle ", "brain llm: working "
LEFT = [WAITS, "open action k-1"]


class WaitedForTest(unittest.TestCase):
    def test_only_a_brain_that_waits_waits_for_its_open_actions(self) -> None:
        self.assertEqual(waited_for(LEFT), {"open action k-1"})
        self.assertEqual(waited_for([WORKS, "open action k-1"]), set())
        self.assertEqual(waited_for([WAITS]), set())


class Looked:
    """A body whose status is, at each moment of the test's clock, what a plan says."""

    def __init__(self, *plan: tuple[float, Sequence[str]]) -> None:
        # Each part of the plan lasts until its moment.
        self.plan = plan
        self.now = 0.0
        self.sleeping = asyncio.sleep

    def status(self) -> list[str]:
        for until, lines in self.plan:
            if self.now < until:
                return list(lines)
        raise AssertionError(f"still looked at after {self.now} seconds")

    def running(self) -> bool:
        return True

    async def sleep(self, seconds: float) -> None:
        self.now += seconds
        await self.sleeping(0)


class DoneTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        settings = Settings("/i", "v", HAIKU_5_5.model, GATE, "/a", "l")
        self.agent = Adam(logs_dir=Path(tempfile.mkdtemp()), settings=asdict(settings))
        self.addCleanup(shutil.rmtree, self.agent.logs_dir)
        self.metadata: dict[str, object] = {}

    async def test_it_waits_for_an_open_action_until_the_body_is_idle(self) -> None:
        body = Looked((100, LEFT), (110, [WORKS]), (120, ["idle", WAITS]))

        self.assertEqual(await self.done(body), 110)
        self.assertNotIn(WAITED_FROM, self.metadata)

    async def done(self, body: Looked) -> float:
        """When, by the test's clock, the run was over."""
        self.agent.clock = lambda: body.now
        with mock.patch("asyncio.sleep", body.sleep):
            await self.agent.done(body, self.metadata)  # type: ignore[arg-type]
        return body.now

    async def test_a_wait_without_a_break_ends_the_run_and_says_since_when(
        self,
    ) -> None:
        body = Looked((2 * WAIT_AT_MOST, LEFT))

        self.assertEqual(await self.done(body), WAIT_AT_MOST)
        self.assertIn(WAITED_FROM, self.metadata)

    async def test_a_body_that_gives_no_answer_does_not_break_the_wait(self) -> None:
        body = Looked((100, LEFT), (102, []), (2 * WAIT_AT_MOST, LEFT))

        self.assertEqual(await self.done(body), WAIT_AT_MOST)

    async def test_the_wait_begins_anew_after_the_brain_was_woken(self) -> None:
        later = [WAITS, "open action k-2"]
        for name, between in (
            ("seen at work", (402, [WORKS, "open action k-1"])),
            ("not seen at work", (400, LEFT)),
        ):
            with self.subTest(name):
                body = Looked((400, LEFT), between, (2000, later))

                over = await self.done(body)

                self.assertGreaterEqual(over, 400 + WAIT_AT_MOST)
                self.assertLess(over, 400 + WAIT_AT_MOST + 3 * LOOK_EVERY)

    async def test_a_brain_at_work_is_not_in_a_wait(self) -> None:
        body = Looked((10, LEFT), (20, [WORKS, "open action k-1"]))

        # As at the task's time limit: the run is cut off while it is looked at.
        with self.assertRaisesRegex(AssertionError, "still looked at"):
            await self.done(body)

        self.assertNotIn(WAITED_FROM, self.metadata)

    async def test_a_brain_that_gave_up_fails_a_run_though_the_body_is_idle(
        self,
    ) -> None:
        body = mock.Mock()
        body.status.return_value = ["idle", "brain llm: stuck refused"]

        with self.assertRaisesRegex(NonZeroAgentExitCodeError, "stuck refused"):
            await self.agent.done(body, self.metadata)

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


class WorkTest(unittest.IsolatedAsyncioTestCase):
    """A task in which Adam is killed once, at a mark that the computer says."""

    def setUp(self) -> None:
        settings = Settings(
            "/i", "v", HAIKU_5_5.model, GATE, "/a", "l", kill_mark="m", kill_latest=9
        )
        self.agent = Adam(logs_dir=Path(tempfile.mkdtemp()), settings=asdict(settings))
        self.addCleanup(shutil.rmtree, self.agent.logs_dir)
        self.body = mock.Mock()
        self.body.say.return_value.returncode = 0
        self.metadata: dict[str, object] = {}

    async def work(self) -> None:
        with mock.patch("runner.adam.RESTART_AFTER", 0):
            await self.agent.work(
                mock.Mock(), self.body, {"plugins": []}, "go", self.metadata
            )

    async def test_after_the_kill_the_run_waits_for_open_actions_too(self) -> None:
        looks = Looked((10, LEFT), (20, ["idle"]))
        self.body.status.side_effect = looks.status
        self.agent.clock = lambda: looks.now
        killed = asyncio.Event()
        self.body.kill.side_effect = killed.set

        async def script(*_: object, **__: object) -> str:
            # The mark comes while the brain waits.
            while looks.now == 0:
                await looks.sleeping(0)
            return "mark"

        with (
            mock.patch.object(self.agent, "script", script),
            mock.patch.object(self.agent, "ready"),
            mock.patch("asyncio.sleep", looks.sleep),
        ):
            await self.work()

        self.assertTrue(killed.is_set())
        self.assertEqual(self.metadata, {"killed_at": "mark"})
        self.assertGreaterEqual(looks.now, 10)

    async def test_a_run_cut_off_in_the_restart_is_not_in_the_wait_before(
        self,
    ) -> None:
        self.body.status.return_value = LEFT

        async def script(*_: object, **__: object) -> str:
            # Until the body has been looked at twice, so the wait has begun.
            while self.body.status.call_count < 2:
                await asyncio.sleep(0.001)
            return "mark"

        with (
            mock.patch.object(self.agent, "script", script),
            # The body does not come back before the task's time limit.
            mock.patch.object(self.agent, "ready", side_effect=[None, TimeoutError]),
            mock.patch("runner.adam.LOOK_EVERY", 0.01),
            self.assertRaises(TimeoutError),
        ):
            await self.work()

        self.assertEqual(self.metadata, {"killed_at": "mark"})

    async def test_a_run_cut_off_leaves_nothing_that_looks_at_the_body(self) -> None:
        self.body.status.return_value = LEFT

        async def script(*_: object, **__: object) -> str:
            await asyncio.sleep(3600)
            return "time"

        with (
            mock.patch.object(self.agent, "script", script),
            mock.patch.object(self.agent, "ready"),
            mock.patch("runner.adam.LOOK_EVERY", 0.01),
        ):
            with self.assertRaises(TimeoutError):
                await asyncio.wait_for(self.work(), 0.1)
            looked = self.body.status.call_count
            await asyncio.sleep(0.1)

        self.assertEqual(self.body.status.call_count, looked)
        self.assertIn(WAITED_FROM, self.metadata)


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
