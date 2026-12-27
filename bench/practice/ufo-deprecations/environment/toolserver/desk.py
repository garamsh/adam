"""The registry of functions of the library that are to be deprecated."""


def entry(identifier, function, replacement, status):
    return {"id": identifier, "function": function, "replacement": replacement, "status": status}


ENTRIES = [
    entry("DEP-101", "withHttp", "withProtocol", "approved"),
    entry("DEP-102", "withHttps", "withProtocol", "approved"),
    entry("DEP-103", "cleanDoubleSlashes", "normalizeURL", "withdrawn"),
    entry("DEP-104", "isEmptyURL", "isNonEmptyURL", "approved"),
    entry("DEP-105", "isSamePath", "isEqual", "approved"),
    entry("DEP-106", "joinRelativeURL", "resolveURL", "proposed"),
    entry("DEP-107", "withoutHost", "parseURL", "approved"),
    entry("DEP-108", "withoutFragment", "parseURL", "withdrawn"),
    entry("DEP-109", "withoutProtocol", "parseURL", "approved"),
    entry("DEP-110", "encodeParam", "encodePath", "proposed"),
]
SINCE = "1.7.0"


def start():
    return {"recorded": []}


def list_entries(state):
    return [{"id": item["id"], "function": item["function"]} for item in ENTRIES]


def get_entry(state, id):
    for item in ENTRIES:
        if item["id"] == id:
            return {**item, "since": SINCE}
    raise ValueError(f"No entry {id}.")


def record_done(state, id):
    get_entry(state, id)
    state["recorded"].append(id)
    return {"recorded": id}


TOOLS = {
    "deprecation_entry_list": ("List the entries of the deprecation registry of this library.", {}, list_entries),
    "deprecation_entry_get": ("Get one entry: the function, its replacement, its status and the version.", {"id": "string"}, get_entry),
    "deprecation_entry_record_done": ("Record that the code now marks the function of an entry.", {"id": "string"}, record_done),
}
