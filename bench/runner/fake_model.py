"""A fake model for the runner's tests: the Messages API with answers fixed beforehand.

It costs nothing and calls nothing. Each request is answered with what `reply` says.
"""

import json
import threading
from collections.abc import Callable
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


@dataclass(frozen=True)
class Reply:
    """A text, or a call of one tool, and the usage to report."""

    text: str = "done"
    tool: str | None = None
    arguments: dict[str, object] | None = None
    input_tokens: int = 100
    output_tokens: int = 10
    status: int = 200
    cut_off: bool = False
    # The request is read and the connection closed with no answer.
    dropped: bool = False


def message(reply: Reply, model: object) -> dict[str, object]:
    if reply.tool is None:
        content: dict[str, object] = {"type": "text", "text": reply.text}
    else:
        content = {
            "type": "tool_use",
            "id": "toolu_fake",
            "name": reply.tool,
            "input": reply.arguments or {},
        }
    return {
        "id": "msg_fake",
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": [content],
        "stop_reason": "tool_use" if reply.tool else "end_turn",
        "stop_sequence": None,
        "usage": {
            "input_tokens": reply.input_tokens,
            "output_tokens": reply.output_tokens,
        },
    }


def stream(whole: dict[str, object], reply: Reply) -> list[dict[str, object]]:
    """The same answer as the events of a stream."""
    content = whole["content"]
    assert isinstance(content, list)
    block = content[0]
    if reply.tool is None:
        start: dict[str, object] = {"type": "text", "text": ""}
        delta = {"type": "text_delta", "text": reply.text}
    else:
        start = {**block, "input": {}}
        arguments = json.dumps(reply.arguments or {})
        delta = {"type": "input_json_delta", "partial_json": arguments}
    begun = {**whole, "content": [], "stop_reason": None}
    begun["usage"] = {"input_tokens": reply.input_tokens, "output_tokens": 1}
    return [
        {"type": "message_start", "message": begun},
        {"type": "content_block_start", "index": 0, "content_block": start},
        {"type": "content_block_delta", "index": 0, "delta": delta},
        {"type": "content_block_stop", "index": 0},
        {
            "type": "message_delta",
            "delta": {"stop_reason": whole["stop_reason"], "stop_sequence": None},
            "usage": {"output_tokens": reply.output_tokens},
        },
        {"type": "message_stop"},
    ]


class FakeModel(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(
        self,
        reply: Callable[[dict[str, object]], Reply],
        address: tuple[str, int] = ("127.0.0.1", 0),
    ) -> None:
        super().__init__(address, Handler)
        self.reply = reply
        # What the question about the key is answered with.
        self.key_status = 200
        self.requests: list[dict[str, object]] = []
        threading.Thread(target=self.serve_forever, daemon=True).start()

    @property
    def url(self) -> str:
        host, port = self.server_address[:2]
        return f"http://{host!s}:{port}"


class Handler(BaseHTTPRequestHandler):
    server: FakeModel
    protocol_version = "HTTP/1.0"

    def log_message(self, format: str, *args: object) -> None:
        """Silent in tests."""

    def do_GET(self) -> None:
        self.send_response(self.server.key_status if self.path == "/v1/key" else 404)
        self.end_headers()

    def do_POST(self) -> None:
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.requests.append(request)
        reply = self.server.reply(request)
        if reply.dropped:
            return
        whole = message(reply, request.get("model"))
        streamed = bool(request.get("stream"))
        self.send_response(reply.status)
        kind = "text/event-stream" if streamed else "application/json"
        self.send_header("Content-Type", kind)
        self.end_headers()
        if reply.status != 200:
            # As an API that repeats in its error what it was sent.
            sent = self.headers.get("Authorization", "")
            self.wfile.write(json.dumps({"error": reply.text, "sent": sent}).encode())
            return
        if not streamed:
            self.wfile.write(json.dumps(whole).encode())
            return
        parts = stream(whole, reply)
        for event in parts[:2] if reply.cut_off else parts:
            data = f"event: {event['type']}\ndata: {json.dumps(event)}\n\n"
            self.wfile.write(data.encode())
