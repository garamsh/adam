"""Tests of the ledger."""

import tempfile
import unittest
from pathlib import Path

from runner.ledger import Ledger, Spent


class LedgerTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.path = Path(temporary.name) / "ledger.jsonl"

    def test_a_settled_call_counts_its_cost(self) -> None:
        ledger = Ledger(self.path)
        call = ledger.reserve("a", 0.5, 1, 1)
        assert call is not None
        ledger.settle("a", call, 0.1)
        self.assertEqual(ledger.spent("a"), Spent(0.1, 1))

    def test_refuses_a_call_that_could_pass_the_limit_of_the_run(self) -> None:
        ledger = Ledger(self.path)
        ledger.reserve("a", 0.6, 1, 10)
        self.assertIsNone(ledger.reserve("a", 0.6, 1, 10))
        self.assertIsNotNone(ledger.reserve("b", 0.6, 1, 10))

    def test_refuses_a_call_that_could_pass_the_limit_of_all_runs(self) -> None:
        ledger = Ledger(self.path)
        ledger.reserve("a", 0.6, 1, 1)
        self.assertIsNone(ledger.reserve("b", 0.6, 1, 1))

    def test_a_call_never_settled_stays_counted_after_a_restart(self) -> None:
        Ledger(self.path).reserve("a", 0.25, 1, 1)
        again = Ledger(self.path)
        self.assertEqual(again.spent("a"), Spent(0.25, 1))
        self.assertEqual(again.total(), 0.25)


if __name__ == "__main__":
    unittest.main()
