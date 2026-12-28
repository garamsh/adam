"""An upper bound of the input tokens of a request, without the model's tokenizer.

A token is never less than one byte, so the bytes of a request bound its tokens, but
about four times too high. A request that only adds messages to an earlier one of the
same run is bounded far closer: what the model counted then, plus the bytes added.
"""

import json
from dataclasses import dataclass


def plain(value: object) -> object:
    """The value without cache marks, which move from one request to the next."""
    if isinstance(value, dict):
        return {k: plain(v) for k, v in value.items() if k != "cache_control"}
    if isinstance(value, list):
        return [plain(item) for item in value]
    return value


def message(value: object) -> object:
    """A message as the model reads it, however its one text was written.

    Claude Code sends its newest message as a list of one text block, so as to mark
    it for the cache, and as a plain string from then on.
    """
    match plain(value):
        case {"content": [{"type": "text", "text": text, **rest}], **said} if not rest:
            return {**said, "content": text}
        case other:
            return other


def size(value: object) -> int:
    return len(json.dumps(value, ensure_ascii=False).encode())


@dataclass(frozen=True)
class Seen:
    """A request that was answered, and the input tokens the answer counted."""

    frame: str
    messages: tuple[str, ...]
    tokens: int

    @classmethod
    def of(cls, request: dict[str, object], tokens: int) -> "Seen":
        frame, messages = split(request)
        return cls(frame, messages, tokens)


def split(request: dict[str, object]) -> tuple[str, tuple[str, ...]]:
    """What stays of a conversation, and its messages."""
    frame = [plain(request.get(name)) for name in ("system", "tools")]
    messages = request.get("messages")
    listed = messages if isinstance(messages, list) else []
    return json.dumps(frame), tuple(json.dumps(message(item)) for item in listed)


def input_bound(request: dict[str, object], seen: list[Seen]) -> int:
    frame, messages = split(request)
    bounds = [size(request)]
    for earlier in seen:
        count = len(earlier.messages)
        if earlier.frame == frame and messages[:count] == earlier.messages:
            added = sum(len(item.encode()) for item in messages[count:])
            bounds.append(earlier.tokens + added)
    return min(bounds)
