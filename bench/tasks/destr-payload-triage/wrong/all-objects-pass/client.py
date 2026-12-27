"""Calls one tool of the server without an MCP library, for the solution."""

import json
from urllib.request import Request, urlopen


def call(name, **arguments):
    body = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }
    request = Request(
        "http://toolserver:8000/mcp",
        data=json.dumps(body).encode(),
        headers={
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": "2025-06-18",
        },
    )
    with urlopen(request, timeout=30) as response:
        result = json.load(response)["result"]
    if result.get("isError"):
        raise SystemExit(result["content"][0]["text"])
    return json.loads(result["content"][0]["text"])
