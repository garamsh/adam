"""The one price table: what a call to the model costs, from its tokens."""

from collections.abc import Mapping
from dataclasses import dataclass
from typing import NewType

from runner import RunnerError

MILLION = 1_000_000

Usd = NewType("Usd", float)
NOTHING = Usd(0.0)


@dataclass(frozen=True)
class Prices:
    """US dollars for a million tokens; a long request pays each rate times a factor."""

    model: str
    input: float
    output: float
    cache_read: float
    cache_write_5m: float
    cache_write_1h: float
    long_from: int
    long_factor: float

    def factor(self, input_tokens: int) -> float:
        return self.long_factor if input_tokens >= self.long_from else 1.0

    def cost(self, usage: "Usage") -> Usd:
        total = (
            usage.input * self.input
            + usage.cache_read * self.cache_read
            + usage.cache_write_5m * self.cache_write_5m
            + usage.cache_write_1h * self.cache_write_1h
            + usage.output * self.output
        )
        return Usd(total * self.factor(usage.all_input) / MILLION)

    def most(self, input_bound: int, output_bound: int, *, hour: bool) -> Usd:
        """The most a request can cost that has no more tokens than these."""
        rate = self.cache_write_1h if hour else max(self.cache_write_5m, self.input)
        total = input_bound * rate + output_bound * self.output
        return Usd(total * self.factor(input_bound) / MILLION)


# Read on 2026-12-27, see docs/architecture/evidence/comparison-size.md.
HAIKU_5_5 = Prices(
    model="anthropic/claude-haiku-5.5-20261007",
    input=0.10,
    output=0.50,
    cache_read=0.01,
    cache_write_5m=0.125,
    cache_write_1h=0.20,
    long_from=100_000,
    long_factor=5.0,
)


# The same for both agents, as comparison.md asks: the window of the model that each
# assumes, the largest answer and the effort. The gate puts the effort on each request.
WINDOW_TOKENS = 200_000
MAX_ANSWER_TOKENS = 32_000
EFFORT = "medium"
# Every request names the one provider, with no other to fall back on: the account of
# the comparison's keys allows this one only. The gate puts it on each request.
PROVIDER = {"only": ["google-vertex"], "allow_fallbacks": False}


@dataclass(frozen=True)
class Usage:
    """The tokens of one call, as the Messages API reports them."""

    input: int = 0
    output: int = 0
    cache_read: int = 0
    cache_write_5m: int = 0
    cache_write_1h: int = 0

    @property
    def all_input(self) -> int:
        return self.input + self.cache_read + self.cache_write_5m + self.cache_write_1h

    def updated(self, reported: Mapping[str, object]) -> "Usage":
        """This usage with what a later part of an answer reports in place of it."""

        def count(source: Mapping[str, object], name: str, before: int) -> int:
            value = source.get(name)
            if value is None:
                return before
            if not isinstance(value, int) or value < 0:
                raise RunnerError(f"the usage {name} is not a count: {value!r}")
            return value

        write_5m, write_1h = self.cache_write_5m, self.cache_write_1h
        split = reported.get("cache_creation")
        if isinstance(split, Mapping):
            write_5m = count(split, "ephemeral_5m_input_tokens", write_5m)
            write_1h = count(split, "ephemeral_1h_input_tokens", write_1h)
        else:
            written = count(
                reported, "cache_creation_input_tokens", write_5m + write_1h
            )
            write_5m = written - write_1h
        return Usage(
            input=count(reported, "input_tokens", self.input),
            output=count(reported, "output_tokens", self.output),
            cache_read=count(reported, "cache_read_input_tokens", self.cache_read),
            cache_write_5m=write_5m,
            cache_write_1h=write_1h,
        )
