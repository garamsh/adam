"""Tests of the question before the first run, through the gate to the fake model."""

import ssl
import tempfile
import unittest
from collections.abc import Callable
from pathlib import Path

from runner import RunnerError, preflight
from runner.fake_model import FakeModel, Reply
from runner.gate import Gate, Upstream
from runner.ledger import Ledger
from runner.prices import EFFORT, HAIKU_5_5, PROVIDER, Usd

DOLLAR = Usd(1)


def always(reply: Reply) -> Callable[[dict[str, object]], Reply]:
    return lambda _: reply


class Reached(Gate[Ledger]):
    def reach(self) -> tuple[str, ssl.SSLContext | None]:
        return f"http://127.0.0.1:{self.server_address[1]}", None


class AskTest(unittest.TestCase):
    def start(
        self,
        reply: Callable[[dict[str, object]], Reply] = lambda _: Reply(),
        total: Usd = DOLLAR,
    ) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.model = FakeModel(reply)
        self.ledger = Ledger(Path(temporary.name) / "ledger.jsonl")
        self.addCleanup(self.ledger.close)
        upstream = Upstream(self.model.url, "a-secret-key")
        self.gate = Reached(("127.0.0.1", 0), upstream, self.ledger, HAIKU_5_5, total)
        self.gate.serve_in_background()
        for server in (self.gate, self.model):
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)

    def test_asks_as_the_runs_do_and_counts_what_it_costs(self) -> None:
        self.start()

        preflight.ask_the_model(self.gate)

        (sent,) = self.model.requests
        self.assertEqual(sent["model"], HAIKU_5_5.model)
        self.assertEqual(sent["provider"], PROVIDER)
        self.assertEqual(sent["output_config"], {"effort": EFFORT})
        self.assertTrue(sent["tools"])
        self.assertAlmostEqual(self.ledger.total(), 15 / 1_000_000)

    def test_no_run_begins_when_the_model_does_not_answer(self) -> None:
        cases = {
            "404": (Reply(status=404, text="no endpoint"), "404 .*no endpoint"),
            "429": (Reply(status=429, text="slow down"), "429 .*slow down"),
            "529": (Reply(status=529, text="overloaded"), "529 .*overloaded"),
            "cut off": (Reply(cut_off=True), "cut off"),
            "no answer": (Reply(dropped=True), "no answer"),
        }
        for name, (reply, said) in cases.items():
            with self.subTest(name):
                # The same question passes when answered.
                self.start()
                preflight.ask_the_model(self.gate)
                self.start(always(reply))
                with self.assertRaisesRegex(RunnerError, said) as refused:
                    preflight.ask_the_model(self.gate)
                self.assertNotIn("a-secret-key", str(refused.exception))
                self.assertEqual(self.gate.runs, {})

    def test_with_the_budget_spent_the_runs_say_so_themselves(self) -> None:
        self.start(total=Usd(0))

        preflight.ask_the_model(self.gate)

        self.assertEqual(self.model.requests, [])


if __name__ == "__main__":
    unittest.main()
