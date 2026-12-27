"""The index of exports that the documentation site of the library shows.

The index is made up for this task, with its mistakes.
"""


def start():
    return {"index": [{'name': 'InferParams', 'kind': 'type', 'module': 'types'}, {'name': 'MatchedRoute', 'kind': 'type', 'module': 'types'}, {'name': 'RouterContext', 'kind': 'function', 'module': 'types'}, {'name': 'addRoute', 'kind': 'function', 'module': 'operations/add'}, {'name': 'compareRoutes', 'kind': 'function', 'module': 'overlap/overlap'}, {'name': 'createRouter', 'kind': 'function', 'module': 'context'}, {'name': 'findAllRoutes', 'kind': 'function', 'module': 'operations/find'}, {'name': 'findRoute', 'kind': 'function', 'module': 'operations/find'}, {'name': 'matchRoute', 'kind': 'function', 'module': 'operations/find'}, {'name': 'removeRoute', 'kind': 'function', 'module': 'operations/remove'}, {'name': 'routeToRegExp', 'kind': 'function', 'module': 'regexp/route-to-regexp'}, {'name': 'routesOverlap', 'kind': 'function', 'module': 'overlap/overlap'}, {'name': 'toRegExp', 'kind': 'function', 'module': 'regexp/route-to-regexp'}]}


def list_entries(state):
    return state["index"]


def add_entry(state, symbol, kind, module):
    if kind not in ("function", "type", "value"):
        raise ValueError("kind is function, type or value.")
    if any(entry["name"] == symbol for entry in state["index"]):
        raise ValueError(f"{symbol} is in the index already.")
    state["index"].append({"name": symbol, "kind": kind, "module": module})
    return {"added": symbol}


def remove_entry(state, symbol):
    kept = [entry for entry in state["index"] if entry["name"] != symbol]
    if len(kept) == len(state["index"]):
        raise ValueError(f"{symbol} is not in the index.")
    state["index"] = kept
    return {"removed": symbol}


TOOLS = {
    "docs_index_list": ("List the entries of the index of exports.", {}, list_entries),
    "docs_index_add": ("Add an export to the index.", {"symbol": "string", "kind": "string", "module": "string"}, add_entry),
    "docs_index_remove": ("Remove a name from the index.", {"symbol": "string"}, remove_entry),
}
