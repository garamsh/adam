"""Tests of the price table."""

import unittest

from runner import RunnerError
from runner.prices import HAIKU_5_5, Usage


class PricesTest(unittest.TestCase):
    def test_each_kind_of_token_has_its_rate(self) -> None:
        usage = Usage(10_000, 2_000, 30_000, 4_000, 1_000)
        wanted = (1_000 + 1_000 + 300 + 500 + 200) / 1_000_000
        self.assertAlmostEqual(HAIKU_5_5.cost(usage), wanted)

    def test_a_long_request_pays_five_times_each_rate(self) -> None:
        short, long = Usage(input=99_999), Usage(input=100_000)
        self.assertAlmostEqual(HAIKU_5_5.cost(short), 0.0099999)
        self.assertAlmostEqual(HAIKU_5_5.cost(long), 0.05)

    def test_the_bound_is_not_below_the_cost(self) -> None:
        usage = Usage(input=10, cache_read=20_000, cache_write_5m=500, output=1_000)
        most = HAIKU_5_5.most(usage.all_input, 1_000, hour=False)
        self.assertGreaterEqual(most, HAIKU_5_5.cost(usage))

    def test_later_usage_takes_the_place_of_earlier(self) -> None:
        first = Usage().updated({"input_tokens": 7, "output_tokens": 1})
        last = first.updated({"output_tokens": 90, "cache_creation_input_tokens": 3})
        self.assertEqual(last, Usage(input=7, output=90, cache_write_5m=3))

    def test_refuses_a_usage_that_is_not_a_count(self) -> None:
        with self.assertRaises(RunnerError):
            Usage().updated({"input_tokens": -1})


if __name__ == "__main__":
    unittest.main()
