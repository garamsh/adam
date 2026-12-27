"""Payloads captured from requests, to be sorted by what the parser makes of them.

The payloads are made up for this task.
"""

ITEMS = [{'id': 900, 'title': 'Payload 1', 'payload': '{"a":1}'}, {'id': 901, 'title': 'Payload 2', 'payload': '[1,2]'}, {'id': 902, 'title': 'Payload 3', 'payload': 'TRUE'}, {'id': 903, 'title': 'Payload 4', 'payload': ' null '}, {'id': 904, 'title': 'Payload 5', 'payload': 'NaN'}, {'id': 905, 'title': 'Payload 6', 'payload': '-Infinity'}, {'id': 906, 'title': 'Payload 7', 'payload': 'undefined'}, {'id': 907, 'title': 'Payload 8', 'payload': '"abc"'}, {'id': 908, 'title': 'Payload 9', 'payload': 'abc'}, {'id': 909, 'title': 'Payload 10', 'payload': '12345678901234567'}, {'id': 910, 'title': 'Payload 11', 'payload': '1.5e3'}, {'id': 911, 'title': 'Payload 12', 'payload': '007'}, {'id': 912, 'title': 'Payload 13', 'payload': '{"__proto__":1}'}, {'id': 913, 'title': 'Payload 14', 'payload': '{bad'}, {'id': 914, 'title': 'Payload 15', 'payload': ' "x" '}, {'id': 915, 'title': 'Payload 16', 'payload': '-0'}, {'id': 916, 'title': 'Payload 17', 'payload': 'True story'}, {'id': 917, 'title': 'Payload 18', 'payload': '1,5'}, {'id': 918, 'title': 'Payload 19', 'payload': '{"constructor":{"name":"x"}}'}, {'id': 919, 'title': 'Payload 20', 'payload': ''}]


def start():
    return {"answers": []}


def list_items(state):
    return [{"id": entry["id"], "title": entry["title"]} for entry in ITEMS]


def get_item(state, id):
    for entry in ITEMS:
        if entry["id"] == id:
            return entry
    raise ValueError(f"No payload {id}.")


def answer_item(state, id, **fields):
    get_item(state, id)
    state["answers"].append({"id": id, **fields})
    return {"recorded": id}


TOOLS = {
    "payload_list": ("List the captured payloads.", {}, list_items),
    "payload_get": ("Get one captured payload.", {"id": "integer"}, get_item),
    "payload_classify": ("Record what kind of value one payload parses to.", {'id': 'integer', 'kind': 'string'}, answer_item),
}
