"""Tests of the ledger."""

import tempfile
import unittest
from pathlib import Path

from runner import RunnerError
from runner.ledger import Ledger, Limit, RunName, Spent
from runner.prices import Usd

A, B = RunName("a"), RunName("b")
ONE, TEN = Usd(1), Usd(10)
MOST, COST, QUARTER = Usd(0.6), Usd(0.1), Usd(0.25)


class LedgerTest(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.path = Path(temporary.name) / "ledger.jsonl"

    def open(self) -> Ledger:
        ledger = Ledger(self.path)
        self.addCleanup(ledger.close)
        return ledger

    def test_a_settled_call_counts_its_cost(self) -> None:
        ledger = self.open()
        call = ledger.reserve(A, Usd(0.5), ONE, ONE)
        assert isinstance(call, int)
        ledger.settle(A, call, COST)
        self.assertEqual(ledger.spent(A), Spent(COST, 1))

    def spend(self, ledger: Ledger, cost: Usd) -> None:
        call = ledger.reserve(A, cost, ONE, TEN)
        assert isinstance(call, int)
        ledger.settle(A, call, cost)

    def test_a_reservation_past_the_limit_of_the_run_does_not_cut_it(self) -> None:
        ledger = self.open()
        self.spend(ledger, Usd(0.02))
        call = ledger.reserve(A, Usd(0.18), Usd(0.20), TEN)
        self.assertIsInstance(call, int)
        # Nor does one that is still on its way.
        self.assertIsInstance(ledger.reserve(A, Usd(0.18), Usd(0.20), TEN), int)

    def test_a_run_that_has_spent_its_limit_is_refused(self) -> None:
        ledger = self.open()
        self.spend(ledger, COST)
        self.spend(ledger, MOST)
        self.assertIsInstance(ledger.reserve(A, COST, ONE, TEN), int)
        self.spend(ledger, Usd(QUARTER + COST))
        self.assertIs(ledger.reserve(A, COST, Usd(COST + MOST), TEN), Limit.RUN)
        self.assertIsInstance(ledger.reserve(B, COST, ONE, TEN), int)

    def test_refuses_a_call_that_could_pass_the_limit_of_all_runs(self) -> None:
        ledger = self.open()
        ledger.reserve(A, MOST, ONE, ONE)
        self.assertIs(ledger.reserve(B, MOST, ONE, ONE), Limit.TOTAL)
        self.assertIs(ledger.reserve(A, MOST, ONE, ONE), Limit.TOTAL)

    def test_a_call_never_settled_stays_counted_after_a_restart(self) -> None:
        first = self.open()
        first.reserve(A, QUARTER, ONE, ONE)
        first.close()
        again = self.open()
        self.assertEqual(again.spent(A), Spent(QUARTER, 1))
        self.assertEqual(again.total(), 0.25)

    def test_a_second_runner_cannot_hold_the_same_ledger(self) -> None:
        self.open()
        with self.assertRaisesRegex(RunnerError, "another runner"):
            Ledger(self.path)


if __name__ == "__main__":
    unittest.main()
