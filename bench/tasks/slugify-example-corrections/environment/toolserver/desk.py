"""The examples that the support knowledge base gives of `slugify`.

The examples are made up for this task.
"""

ITEMS = [{'id': 200, 'title': 'Example 1', 'text': 'Hello, World!', 'arguments': {}, 'documented': 'hello-world'}, {'id': 201, 'title': 'Example 2', 'text': "C'est déjà l'été", 'arguments': {}, 'documented': 'c-est-deja-l-ete'}, {'id': 202, 'title': 'Example 3', 'text': '10 | 20 %', 'arguments': {}, 'documented': '10-20'}, {'id': 203, 'title': 'Example 4', 'text': '1,000 reasons', 'arguments': {}, 'documented': '1-000-reasons'}, {'id': 204, 'title': 'Example 5', 'text': 'the quick the fox', 'arguments': {'stopwords': ['the']}, 'documented': 'quick-fox'}, {'id': 205, 'title': 'Example 6', 'text': 'jaja---lol-méméméoo--a', 'arguments': {'max_length': 9}, 'documented': 'jaja-lol-'}, {'id': 206, 'title': 'Example 7', 'text': 'jaja---lol-méméméoo--a', 'arguments': {'max_length': 15, 'word_boundary': True}, 'documented': 'jaja-lol-a'}, {'id': 207, 'title': 'Example 8', 'text': '___This is a test___', 'arguments': {'separator': '_'}, 'documented': 'this_is_a_test'}, {'id': 208, 'title': 'Example 9', 'text': '影師嗎', 'arguments': {}, 'documented': ''}, {'id': 209, 'title': 'Example 10', 'text': '影師嗎', 'arguments': {'allow_unicode': True}, 'documented': '影師嗎'}, {'id': 210, 'title': 'Example 11', 'text': '&amp; &#381;', 'arguments': {}, 'documented': 'amp-z'}, {'id': 211, 'title': 'Example 12', 'text': 'foo &amp; bar', 'arguments': {'entities': False}, 'documented': 'foo-amp-bar'}, {'id': 212, 'title': 'Example 13', 'text': 'one two three four five', 'arguments': {'max_length': 12, 'word_boundary': True, 'save_order': True}, 'documented': 'one-two-four'}, {'id': 213, 'title': 'Example 14', 'text': 'one two three four five', 'arguments': {'max_length': 12, 'word_boundary': True}, 'documented': 'one-two-four'}, {'id': 214, 'title': 'Example 15', 'text': '10 % off', 'arguments': {'replacements': [['%', 'percent']]}, 'documented': '10-percent-off'}, {'id': 215, 'title': 'Example 16', 'text': 'Ünicode CAPS', 'arguments': {'lowercase': False}, 'documented': 'unicode-caps'}, {'id': 216, 'title': 'Example 17', 'text': 'I ♥ 🦄', 'arguments': {}, 'documented': 'i-love'}, {'id': 217, 'title': 'Example 18', 'text': 'THE Thing', 'arguments': {'stopwords': ['the'], 'lowercase': False}, 'documented': 'Thing'}, {'id': 218, 'title': 'Example 19', 'text': 'it\'s 5\'6"', 'arguments': {}, 'documented': 'its-56'}]


def start():
    return {"answers": []}


def list_items(state):
    return [{"id": entry["id"], "title": entry["title"]} for entry in ITEMS]


def get_item(state, id):
    for entry in ITEMS:
        if entry["id"] == id:
            return entry
    raise ValueError(f"No example {id}.")


def answer_item(state, id, **fields):
    get_item(state, id)
    state["answers"].append({"id": id, **fields})
    return {"recorded": id}


TOOLS = {
    "example_list": ("List the documented examples.", {}, list_items),
    "example_get": ("Get one example: its input, its arguments and the documented result.", {"id": "integer"}, get_item),
    "example_correct": ("Replace the documented result of one example.", {'id': 'integer', 'output': 'string'}, answer_item),
}
