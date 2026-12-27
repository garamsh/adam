"""A fake server with many tools, spoken to over the Streamable HTTP transport of MCP.

The tools that do something are in desk.py. The rest only fill the list: each answers
that nothing is there.
"""

import json
from itertools import product
from pathlib import Path

import uvicorn
from mcp import types
from mcp.server.lowlevel import Server

from desk import TOOLS, start

TOOL_COUNT = 200
STATE = Path("/state/state.json")
VERBS = ["list", "get", "search", "create", "update", "delete", "archive", "restore"]
THINGS = [
    "invoice", "meeting_room", "asset", "vacancy", "shipment", "dashboard", "webhook",
    "licence_seat", "expense_claim", "newsletter", "glossary_entry", "survey",
    "rota_shift", "purchase_order", "runbook", "feature_flag", "translation",
    "benchmark", "certificate", "mailing_list", "badge", "locker", "poll",
    "announcement", "template",
]


def schema(names):
    return {
        "type": "object",
        "properties": {name: {"type": kind} for name, kind in names.items()},
        "required": list(names),
    }


def fillers(count):
    for verb, thing in list(product(VERBS, THINGS))[:count]:
        yield types.Tool(
            name=f"{thing}_{verb}",
            description=f"{verb.capitalize()} {thing.replace('_', ' ')} records.",
            inputSchema=schema({} if verb in ("list", "create") else {"id": "string"}),
        )


def listed_tools():
    real = [
        types.Tool(name=name, description=description, inputSchema=schema(arguments))
        for name, (description, arguments, _) in TOOLS.items()
    ]
    everything = [*fillers(TOOL_COUNT - len(real)), *real]
    return sorted(everything, key=lambda tool: tool.name)


def save(state):
    STATE.parent.mkdir(parents=True, exist_ok=True)
    STATE.write_text(json.dumps(state, indent=1, sort_keys=True))


def answer(text, *, failed=False):
    return types.CallToolResult(
        content=[types.TextContent(type="text", text=text)], isError=failed
    )


def build(state):
    async def list_tools(context, params):
        return types.ListToolsResult(tools=listed_tools())

    async def call_tool(context, params):
        if params.name not in TOOLS:
            return answer("No records.")
        _, arguments, handler = TOOLS[params.name]
        given = params.arguments or {}
        if missing := sorted(set(arguments) - set(given)):
            return answer(f"Missing arguments: {', '.join(missing)}", failed=True)
        try:
            result = handler(state, **{name: given[name] for name in arguments})
        except ValueError as refusal:
            return answer(str(refusal), failed=True)
        save(state)
        return answer(json.dumps(result, indent=1))

    return Server("desk", on_list_tools=list_tools, on_call_tool=call_tool)


if __name__ == "__main__":
    state = start()
    save(state)
    app = build(state).streamable_http_app(
        json_response=True, stateless_http=True, host="0.0.0.0"
    )
    uvicorn.run(app, host="0.0.0.0", port=8000, log_level="warning")
