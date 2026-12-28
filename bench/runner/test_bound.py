"""Tests of the bound of a request's input tokens."""

import unittest

from runner.bound import Seen, input_bound, size

FIRST: dict[str, object] = {
    "system": "s" * 4_000,
    "messages": [{"role": "user", "content": "go", "cache_control": {"a": 1}}],
}
ANSWERED = [Seen.of(FIRST, 1_000)]
MORE: dict[str, object] = {
    "system": "s" * 4_000,
    "messages": [
        {"role": "user", "content": "go"},
        {"role": "assistant", "content": "done"},
    ],
}


class BoundTest(unittest.TestCase):
    def test_without_an_earlier_answer_the_bytes_bound_the_tokens(self) -> None:
        self.assertEqual(input_bound(FIRST, []), size(FIRST))

    def test_a_longer_conversation_adds_only_what_was_added(self) -> None:
        bound = input_bound(MORE, ANSWERED)
        self.assertLess(bound, 1_100)
        self.assertGreater(bound, 1_000)

    def test_one_text_is_the_same_message_as_a_list_or_a_string(self) -> None:
        marked = {"type": "text", "text": "go", "cache_control": {"type": "a"}}
        newest = {**FIRST, "messages": [{"role": "system", "content": [marked]}]}
        older = {"role": "system", "content": "go"}
        later = {**FIRST, "messages": [older, {"role": "user", "content": "more"}]}
        self.assertLess(input_bound(later, [Seen.of(newest, 1_000)]), 1_100)

    def test_another_conversation_gets_no_credit(self) -> None:
        other = {**MORE, "system": "t" * 4_000}
        self.assertEqual(input_bound(other, ANSWERED), size(other))


if __name__ == "__main__":
    unittest.main()
