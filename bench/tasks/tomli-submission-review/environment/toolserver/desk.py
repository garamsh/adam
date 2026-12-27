"""Configuration files that wait to be accepted.

The files are made up for this task.
"""

ITEMS = [{'id': 510, 'title': 'Web server', 'content': 'name = "a"\nport = 80'}, {'id': 511, 'title': 'Retry count', 'content': 'a = 1\na = 2'}, {'id': 512, 'title': 'Connection pool', 'content': 'pool = {min = 1, max = 4,}'}, {'id': 513, 'title': 'Nightly job', 'content': 'at = 12:30'}, {'id': 514, 'title': 'Agent id', 'content': '[server]\nid = 007'}, {'id': 515, 'title': 'Windows path', 'content': 'path = "C:\\qemu"'}, {'id': 516, 'title': 'Database', 'content': '[db]\nhost = "x"\n\n[db]\nport = 1'}, {'id': 517, 'title': 'Workers', 'content': '[[worker]]\nn = 1\n\n[worker]\nn = 2'}, {'id': 518, 'title': 'Start date', 'content': 'when = 1979-05-27 07:32:00Z'}, {'id': 519, 'title': 'Sampling', 'content': 'ratio = 1.\n'}, {'id': 520, 'title': 'Quota', 'content': 'limit = 1_000_000'}, {'id': 521, 'title': 'Terminal colour', 'content': 'colour = "\\e[31m"'}, {'id': 522, 'title': 'Timeouts', 'content': 'timeout = null'}, {'id': 523, 'title': 'Nested tables', 'content': '[a.b]\nx = 1\n\n[a]\ny = 2'}, {'id': 524, 'title': 'Logging', 'content': 'verbose = True'}, {'id': 525, 'title': 'Memory map', 'content': 'mask = 0xDEAD_beef\noffset = +0x10'}, {'id': 526, 'title': 'Limits', 'content': 'limits = {cpu = 2,\n  memory = "1G"}'}, {'id': 527, 'title': 'Tags', 'content': 'tags = ["a", "b",]\n"" = 0'}]


def start():
    return {"answers": []}


def list_items(state):
    return [{"id": entry["id"], "title": entry["title"]} for entry in ITEMS]


def get_item(state, id):
    for entry in ITEMS:
        if entry["id"] == id:
            return entry
    raise ValueError(f"No submission {id}.")


def answer_item(state, id, **fields):
    get_item(state, id)
    state["answers"].append({"id": id, **fields})
    return {"recorded": id}


TOOLS = {
    "submission_list": ("List the configuration files waiting for review.", {}, list_items),
    "submission_get": ("Get one submitted file with its content.", {"id": "integer"}, get_item),
    "submission_decide": ("Approve or reject one submission.", {'id': 'integer', 'decision': 'string', 'line': 'integer'}, answer_item),
}
