"""Tests of the gate against the fake model."""

import json
import shutil
import ssl
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from runner import RunnerError, lines
from runner.certs import Authority
from runner.fake_model import FakeModel, Reply
from runner.gate import Gate, Upstream
from runner.ledger import Ledger, RunName
from runner.prices import EFFORT, HAIKU_5_5, Usd

MODEL = HAIKU_5_5.model
RUN = RunName("a")
DOLLAR = Usd(1)
TINY = Usd(0.0001)


def always(reply: Reply) -> Callable[[dict[str, object]], Reply]:
    return lambda _: reply


def in_turn(*replies: Reply) -> Callable[[dict[str, object]], Reply]:
    left = iter(replies)
    return lambda _: next(left)


def reply_of(status: int) -> Callable[[dict[str, object]], Reply]:
    return always(Reply(status=status))


class GateTest(unittest.TestCase):
    def start(
        self,
        reply: Callable[[dict[str, object]], Reply] = lambda _: Reply(),
        total_limit: Usd = DOLLAR,
        key: str = "a-key\n",
    ) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.model = FakeModel(reply)
        self.ledger = Ledger(Path(temporary.name) / "ledger.jsonl")
        self.addCleanup(self.ledger.close)
        self.gate = Gate(
            ("127.0.0.1", 0),
            Upstream(self.model.url, key),
            self.ledger,
            HAIKU_5_5,
            total_limit,
        )
        self.gate.serve_in_background()
        for server in (self.gate, self.model):
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)

    def settled(self) -> dict[str, object]:
        """The line of the ledger that settled the last call."""
        return [x for x in lines.read(self.ledger.path) if x["event"] == "settle"][-1]

    def call(self, token: str, **changes: object) -> tuple[int, str]:
        body = {
            "model": MODEL,
            "max_tokens": 1_000,
            "messages": [{"role": "user", "content": "go"}],
            **changes,
        }
        host, port = self.gate.server_address[:2]
        url = f"http://{host!s}:{port}/{token}/v1/messages?beta=true"
        try:
            with urlopen(Request(url, json.dumps(body).encode()), timeout=10) as answer:
                return answer.status, answer.read().decode()
        except HTTPError as error:
            with error:
                return error.code, error.read().decode()

    def test_passes_a_call_on_with_the_provider_limit_and_counts_it(self) -> None:
        self.start()
        token = self.gate.open(RUN, DOLLAR)
        status, _ = self.call(token)
        self.assertEqual(status, 200)
        self.assertEqual(
            self.model.requests[0]["provider"],
            {"only": ["google-vertex"], "allow_fallbacks": False},
        )
        spent = self.ledger.spent(RUN)
        self.assertEqual(spent.calls, 1)
        self.assertAlmostEqual(spent.cost_usd, (100 * 0.1 + 10 * 0.5) / 1_000_000)

    def test_is_reached_over_tls_by_who_trusts_the_runner(self) -> None:
        self.start()
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder)
        authority = Authority.make(folder)
        authority.issue("127.0.0.1", folder / "gate.pem", folder / "gate.key")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(folder / "gate.pem", folder / "gate.key")
        self.gate.listen_tls(0, context)
        assert self.gate.tls
        port = self.gate.tls.getsockname()[1]
        url = f"https://127.0.0.1:{port}/{self.gate.open(RUN, DOLLAR)}/v1/messages"
        body = {"model": MODEL, "max_tokens": 1_000, "messages": [], "stream": False}
        request = Request(url, json.dumps(body).encode())
        trusting = ssl.create_default_context(cafile=str(authority.bundle))

        with urlopen(request, timeout=10, context=trusting) as answer:
            self.assertEqual(answer.status, 200)

        # The server says of the handshake it lost, which is what is asked for here.
        with (
            mock.patch.object(self.gate, "handle_error"),
            self.assertRaises(URLError),
        ):
            urlopen(request, timeout=10, context=ssl.create_default_context())

    def test_both_agents_think_with_the_one_effort(self) -> None:
        self.start()
        self.call(self.gate.open(RUN, DOLLAR), output_config={"effort": "max"})
        sent = self.model.requests[0]["output_config"]
        self.assertEqual(sent, {"effort": EFFORT})

    def test_counts_a_streamed_answer_from_its_last_usage(self) -> None:
        self.start()
        status, body = self.call(self.gate.open(RUN, DOLLAR), stream=True)
        self.assertEqual(status, 200)
        self.assertIn("message_stop", body)
        self.assertAlmostEqual(self.ledger.spent(RUN).cost_usd, 15 / 1_000_000)

    def test_a_cut_off_answer_costs_all_that_was_reserved(self) -> None:
        self.start(lambda _: Reply(cut_off=True))
        token = self.gate.open(RUN, DOLLAR)
        self.call(token, stream=True)
        self.assertGreater(self.ledger.spent(RUN).cost_usd, 500 / 1_000_000)
        self.assertTrue(self.gate.close(token).provider_failed)
        self.assertIs(self.settled()["whole"], False)

    def test_the_line_of_a_call_keeps_how_its_answer_went(self) -> None:
        self.start()
        token = self.gate.open(RUN, DOLLAR)

        self.call(token, stream=True)
        self.gate.close(token)

        kept = self.settled()
        self.assertEqual(
            (kept["whole"], kept["stop"], kept["agent_left"]), (True, "end_turn", False)
        )
        self.assertEqual(
            kept["usage"],
            {
                "input": 100,
                "output": 10,
                "cache_read": 0,
                "cache_write_5m": 0,
                "cache_write_1h": 0,
            },
        )
        self.assertIn("seconds", kept)
        self.assertNotIn("text", kept)

    def test_closing_a_run_waits_for_the_call_still_on_its_way(self) -> None:
        def slow(_: dict[str, object]) -> Reply:
            time.sleep(0.3)
            return Reply()

        self.start(slow)
        token = self.gate.open(RUN, DOLLAR)
        calling = threading.Thread(target=self.call, args=(token,))
        calling.start()
        while not self.model.requests:
            time.sleep(0.01)
        self.gate.close(token)
        self.assertAlmostEqual(self.ledger.spent(RUN).cost_usd, 15 / 1_000_000)
        calling.join()

    def test_stops_after_the_call_that_reaches_the_limit_and_says_so(self) -> None:
        self.start()
        # Below what is reserved for a call, and below what the call costs.
        token = self.gate.open(RUN, Usd(0.00001))
        self.assertEqual(self.call(token)[0], 200)
        status, body = self.call(token)
        self.assertEqual(status, 400)
        self.assertIn("cost limit", body)
        self.assertEqual(len(self.model.requests), 1)
        seen = self.gate.close(token)
        self.assertEqual(
            (seen.refused_for_cost, seen.refused_for_budget), (True, False)
        )

    def test_holds_the_limit_of_all_runs(self) -> None:
        self.start(total_limit=TINY)
        token = self.gate.open(RUN, DOLLAR)
        status, body = self.call(token)
        self.assertEqual(status, 400)
        self.assertIn("budget", body)
        self.assertEqual(self.model.requests, [])
        seen = self.gate.close(token)
        self.assertEqual(
            (seen.refused_for_cost, seen.refused_for_budget), (False, True)
        )

    def test_the_one_model_and_provider_stand_in_place_of_any_asked(self) -> None:
        self.start()
        token = self.gate.open(RUN, DOLLAR)
        self.call(token, model="another", provider={"only": ["Other"]})
        self.assertEqual(self.model.requests[0]["model"], MODEL)
        provider = self.model.requests[0]["provider"]
        assert isinstance(provider, dict)
        self.assertEqual(provider["only"], ["google-vertex"])

    def test_refuses_what_could_change_the_price_or_reach_the_network(self) -> None:
        self.start()
        token = self.gate.open(RUN, DOLLAR)
        url = {"type": "image", "source": {"type": "url", "url": "https://a.example"}}
        result = {"type": "tool_result", "tool_use_id": "t", "content": [url]}
        hour = {"type": "text", "text": "a", "cache_control": {"ttl": "1h"}}
        cases: dict[str, dict[str, object]] = {
            "other models": {"models": ["another"]},
            "speed": {"speed": "fast"},
            "plugins": {"plugins": [{"id": "web"}]},
            "web search": {"tools": [{"type": "web_search_20250305", "name": "w"}]},
            "a fetched image": {"messages": [{"role": "user", "content": [url]}]},
            "inside a result": {"messages": [{"role": "user", "content": [result]}]},
            "a cache of an hour": {"system": [hour]},
            "the whole cached for an hour": {"cache_control": {"ttl": "1h"}},
            "compaction": {"context_management": {"edits": [{"type": "compact_1"}]}},
            "a task budget": {"output_config": {"task_budget": {}}},
            "no count of tokens": {"max_tokens": True},
        }
        for name, changes in cases.items():
            with self.subTest(name):
                self.assertEqual(self.call(token, **changes)[0], 400)
        self.assertEqual(self.model.requests, [])
        self.assertEqual(self.ledger.total(), 0)

    def test_what_claude_code_sends_is_passed_on(self) -> None:
        self.start()
        status, _ = self.call(
            self.gate.open(RUN, DOLLAR),
            metadata={"user_id": "a"},
            thinking={"type": "adaptive"},
            output_config={"effort": "medium"},
            context_management={"edits": [{"type": "clear_thinking_20251015"}]},
            tools=[{"name": "Bash", "input_schema": {"type": "object"}}],
        )
        self.assertEqual(status, 200)

    def test_what_adams_brain_sends_is_passed_on(self) -> None:
        self.start()
        mark = {"type": "ephemeral"}

        status, _ = self.call(
            self.gate.open(RUN, DOLLAR),
            cache_control=mark,
            system=[{"type": "text", "text": "a", "cache_control": mark}],
        )

        self.assertEqual(status, 200)
        self.assertEqual(self.model.requests[0]["cache_control"], mark)

    def test_the_key_is_in_nothing_that_goes_to_the_agent(self) -> None:
        self.start(lambda _: Reply(status=401), key="a-secret-key")
        status, body = self.call(self.gate.open(RUN, DOLLAR))
        self.assertEqual(status, 401)
        self.assertNotIn("a-secret-key", body)
        self.assertNotIn("a-secret-key", repr(self.gate.upstream))

    def test_a_key_of_other_signs_is_refused_without_being_shown(self) -> None:
        with self.assertRaises(RunnerError) as refused:
            Upstream("http://localhost", "a-secret\nkey")
        self.assertNotIn("a-secret", str(refused.exception))

    def test_a_key_file_that_holds_more_than_the_key_is_refused(self) -> None:
        for text in (
            "NAME=a-secret\n",
            "a-secret\n\n",
            "a-secret\nmore\n",
            " a-secret",
        ):
            with self.subTest(text=text), self.assertRaises(RunnerError):
                Upstream("http://localhost", text)
        for text in ("a-secret", "a-secret\n", "a-secret\r\n"):
            self.assertEqual(Upstream("http://localhost", text).key, "a-secret")

    def test_a_key_the_api_does_not_take_is_found_without_a_call(self) -> None:
        self.start(key="a-secret-key")
        self.gate.upstream.check()

        self.model.key_status = 401
        with self.assertRaisesRegex(RunnerError, "401") as refused:
            self.gate.upstream.check()

        self.assertNotIn("a-secret-key", str(refused.exception))
        self.assertEqual(self.model.requests, [])

    def test_tells_the_providers_errors_from_a_wrong_request(self) -> None:
        cases = {status: False for status in (400, 413, 418, 422)}
        cases |= {status: True for status in (401, 402, 403, 404, 408, 429, 500, 529)}
        for status, of_the_provider in cases.items():
            with self.subTest(status=status):
                self.start(reply_of(status))
                token = self.gate.open(RUN, DOLLAR)
                self.call(token)
                seen = self.gate.close(token)
                self.assertEqual(seen.provider_failed, of_the_provider)
                self.assertTrue(seen.never_answered)

    def test_keeps_what_the_provider_said_while_the_model_never_answered(self) -> None:
        cases = {
            "404": (Reply(status=404), "404 "),
            "429": (Reply(status=429), "429 "),
            "529": (Reply(status=529), "529 "),
            "cut off": (Reply(cut_off=True), "cut off"),
            "no answer": (Reply(dropped=True), "no answer"),
        }
        for name, (reply, said) in cases.items():
            with self.subTest(name):
                self.start(always(reply), key="a-secret-key")
                token = self.gate.open(RUN, DOLLAR)
                self.call(token, stream=True)
                seen = self.gate.close(token)
                self.assertTrue(seen.never_answered)
                self.assertEqual((seen.answered, seen.provider_failed), (0, True))
                self.assertIn(said, seen.said)
                self.assertNotIn("a-secret-key", seen.said)

    def test_the_last_error_since_the_last_answer_decides(self) -> None:
        cases = {
            "the request after the provider": ([529, 400], False),
            "the provider after the request": ([400, 529], True),
            "an answer in between": ([529, 200], False),
            "the provider after an answer": ([400, 200, 429], True),
        }
        for name, (statuses, of_the_provider) in cases.items():
            with self.subTest(name):
                self.start(in_turn(*(Reply(status=status) for status in statuses)))
                token = self.gate.open(RUN, DOLLAR)
                for _ in statuses:
                    self.call(token)
                seen = self.gate.close(token)
                self.assertEqual(seen.provider_failed, of_the_provider)
                self.assertEqual(seen.never_answered, 200 not in statuses)

    def test_a_request_the_gate_refuses_is_the_agents_own_error(self) -> None:
        self.start(reply_of(529))
        token = self.gate.open(RUN, DOLLAR)
        self.call(token)
        self.call(token, speed="fast")
        seen = self.gate.close(token)
        self.assertEqual((seen.provider_failed, seen.never_answered), (False, True))
        self.assertIn("the gate refused", seen.said)

    def test_a_call_dropped_without_an_answer_costs_its_most(self) -> None:
        self.start(lambda _: Reply(dropped=True))
        status, _ = self.call(self.gate.open(RUN, DOLLAR))
        self.assertEqual(status, 502)
        self.assertGreater(self.ledger.spent(RUN).cost_usd, 500 / 1_000_000)

    def test_a_call_that_was_never_sent_costs_nothing(self) -> None:
        self.start()
        self.model.shutdown()
        self.model.server_close()
        status, _ = self.call(self.gate.open(RUN, DOLLAR))
        self.assertEqual(status, 502)
        self.assertEqual(self.ledger.total(), 0)

    def test_a_server_that_failed_on_the_way_may_have_billed(self) -> None:
        self.start(lambda _: Reply(status=504))
        self.call(self.gate.open(RUN, DOLLAR))
        self.assertGreater(self.ledger.total(), 500 / 1_000_000)

    def test_a_failure_of_the_api_costs_nothing_and_is_counted_apart(self) -> None:
        self.start(lambda _: Reply(status=503))
        token = self.gate.open(RUN, DOLLAR)
        self.assertEqual(self.call(token)[0], 503)
        self.assertEqual(self.ledger.total(), 0)
        self.assertTrue(self.gate.close(token).provider_failed)

    def test_an_address_of_no_run_is_refused(self) -> None:
        self.start()
        self.assertEqual(self.call("unknown")[0], 404)


if __name__ == "__main__":
    unittest.main()
