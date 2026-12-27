"""Tests of the gate against the fake model."""

import json
import tempfile
import threading
import time
import unittest
from collections.abc import Callable
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from runner.fake_model import FakeModel, Reply
from runner.gate import Gate, Upstream
from runner.ledger import Ledger, RunName
from runner.prices import HAIKU_5_5, Usd

MODEL = HAIKU_5_5.model
RUN = RunName("a")
DOLLAR = Usd(1)
TINY = Usd(0.0001)


class GateTest(unittest.TestCase):
    def start(
        self,
        reply: Callable[[dict[str, object]], Reply] = lambda _: Reply(),
        total_limit: Usd = DOLLAR,
    ) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.model = FakeModel(reply)
        self.ledger = Ledger(Path(temporary.name) / "ledger.jsonl")
        self.gate = Gate(
            ("127.0.0.1", 0),
            Upstream(self.model.url, "key"),
            self.ledger,
            HAIKU_5_5,
            total_limit,
        )
        self.gate.serve_in_background()
        for server in (self.gate, self.model):
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)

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
            {"only": ["Anthropic"], "allow_fallbacks": False},
        )
        spent = self.ledger.spent(RUN)
        self.assertEqual(spent.calls, 1)
        self.assertAlmostEqual(spent.cost_usd, (100 * 0.1 + 10 * 0.5) / 1_000_000)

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
        self.assertEqual(self.gate.close(token).unanswered, 1)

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

    def test_stops_before_the_limit_and_says_so(self) -> None:
        self.start()
        token = self.gate.open(RUN, TINY)
        status, body = self.call(token)
        self.assertEqual(status, 400)
        self.assertIn("cost limit", body)
        self.assertEqual(self.model.requests, [])
        self.assertTrue(self.gate.close(token).refused_for_cost)

    def test_holds_the_limit_of_all_runs(self) -> None:
        self.start(total_limit=TINY)
        self.assertEqual(self.call(self.gate.open(RUN, DOLLAR))[0], 400)

    def test_takes_no_other_model(self) -> None:
        self.start()
        status, _ = self.call(self.gate.open(RUN, DOLLAR), model="another")
        self.assertEqual(status, 400)
        self.assertEqual(self.model.requests, [])

    def test_a_failure_of_the_api_costs_nothing_and_is_counted_apart(self) -> None:
        self.start(lambda _: Reply(status=503))
        token = self.gate.open(RUN, DOLLAR)
        self.assertEqual(self.call(token)[0], 503)
        self.assertEqual(self.ledger.total(), 0)
        self.assertEqual(self.gate.close(token).unanswered, 1)

    def test_an_address_of_no_run_is_refused(self) -> None:
        self.start()
        self.assertEqual(self.call("unknown")[0], 404)


if __name__ == "__main__":
    unittest.main()
