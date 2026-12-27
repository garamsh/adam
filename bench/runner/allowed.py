"""What of an agent's request reaches the model: only what is listed here.

A field that is not listed could change the price of a call, or let the model reach the
network for an agent that has none, so it is refused and not dropped unseen.
"""

from runner import RunnerError

FIELDS = frozenset(
    {
        "cache_control",
        "context_management",
        "max_tokens",
        "messages",
        "metadata",
        "model",
        "output_config",
        "provider",
        "stop_sequences",
        "stream",
        "system",
        "temperature",
        "thinking",
        "tool_choice",
        "tools",
        "top_k",
        "top_p",
    }
)
OUTPUT_FIELDS = frozenset({"effort", "format"})
# A source of these kinds is inside the request; any other is fetched by the model.
SOURCES = frozenset({"base64", "text", "content"})


class Refused(RunnerError):
    """A request the gate does not pass on. Its words may be told to the agent."""


def objects(value: object) -> list[dict[str, object]]:
    if not isinstance(value, list):
        return []
    return [item for item in value if isinstance(item, dict)]


def check_blocks(blocks: object) -> None:
    for block in objects(blocks):
        source = block.get("source")
        if block.get("type") in ("image", "document"):
            if not isinstance(source, dict) or source.get("type") not in SOURCES:
                raise Refused("only a source inside the request is served here")
            check_blocks(source.get("content"))
        check_blocks(block.get("content"))


def check_cache(value: object) -> None:
    if isinstance(value, dict):
        mark = value.get("cache_control")
        if isinstance(mark, dict) and mark.get("ttl", "5m") != "5m":
            raise Refused("only the cache of five minutes is served here")
        for item in value.values():
            check_cache(item)
    elif isinstance(value, list):
        for item in value:
            check_cache(item)


def check_management(management: object) -> None:
    """An edit other than clearing, such as compaction, is billed work of the model."""
    if not isinstance(management, dict):
        return
    if set(management) - {"edits"} or any(
        not str(edit.get("type", "")).startswith("clear_")
        for edit in objects(management.get("edits"))
    ):
        raise Refused("only clearing is served of the context's management")


def check(request: object) -> dict[str, object]:
    """The request, when all of it may be passed on. Raises Refused."""
    if not isinstance(request, dict):
        raise Refused("the request is not an object")
    unknown = sorted(set(request) - FIELDS)
    if unknown:
        raise Refused(f"these fields are not served here: {', '.join(unknown)}")
    output = request.get("max_tokens")
    if type(output) is not int or output < 1:
        raise Refused("max_tokens is not a count")
    # A tool of another kind is one the model's side runs, such as a web search.
    if any(
        tool.get("type", "custom") != "custom" for tool in objects(request.get("tools"))
    ):
        raise Refused("only the agent's own tools are served here")
    settings = request.get("output_config")
    if isinstance(settings, dict) and set(settings) - OUTPUT_FIELDS:
        raise Refused("this setting of the answer is not served here")
    check_management(request.get("context_management"))
    check_blocks(request.get("system"))
    for message in objects(request.get("messages")):
        check_blocks(message.get("content"))
    check_cache(request)
    return request
