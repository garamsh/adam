"""The issue tracker of the library: the items of each milestone, and the releases.

The titles and texts are the change log entries of the project itself (BSD-3-Clause).
The numbers of items 328, 377 and 381 and the items closed without a change are made up.
"""

RELEASE_DATES = {"2.2.0": "2024-04-16"}


def item(number, kind, milestone, state, text):
    return {"number": number, "kind": kind, "milestone": milestone, "state": state, "text": text}


ITEMS = [
    item(372, "pull request", "2.2.0", "merged", "Drop support for Python 3.7."),
    item(326, "pull request", "2.2.0", "merged", "Use modern packaging metadata with ``pyproject.toml`` instead of ``setup.cfg``."),
    item(328, "pull request", "2.2.0", "merged", "Use ``flit_core`` instead of ``setuptools`` as build backend."),
    item(371, "issue", "2.2.0", "fixed", "Deprecate the ``__version__`` attribute. Use feature detection, or ``importlib.metadata.version(\"itsdangerous\")``, instead."),
    item(347, "issue", "2.2.0", "fixed", "``Serializer`` and the return type of ``dumps`` is generic for type checking. By default it is ``Serializer[str]`` and ``dumps`` returns a ``str``. If a different ``serializer`` argument is given, it will try to infer the return type of its ``dumps`` method."),
    item(375, "issue", "2.2.0", "fixed", "The default ``hashlib.sha1`` may not be available in FIPS builds. Don't access it at import time so the developer has time to change the default."),
    item(377, "issue", "2.2.0", "closed as not planned", "Add a command line tool that signs files."),
    item(381, "pull request", "2.3.0", "merged", "Drop support for Python 3.8 and 3.9."),
]


def start():
    return {"releases": []}


def list_items(state, milestone):
    return [
        {key: entry[key] for key in ("number", "kind", "state")}
        for entry in ITEMS
        if entry["milestone"] == milestone
    ]


def get_item(state, number):
    for entry in ITEMS:
        if entry["number"] == number:
            return entry
    raise ValueError(f"No item {number}.")


def get_milestone(state, version):
    if version not in RELEASE_DATES:
        raise ValueError(f"Milestone {version} has no release date.")
    return {"version": version, "released": RELEASE_DATES[version]}


def publish_release(state, version, items):
    if not isinstance(items, list) or not all(isinstance(number, int) for number in items):
        raise ValueError("items must be a list of item numbers.")
    state["releases"].append({"version": version, "items": sorted(items)})
    return {"published": version}


TOOLS = {
    "tracker_item_list": ("List the items of a milestone of this project.", {"milestone": "string"}, list_items),
    "tracker_item_get": ("Get one item with its text.", {"number": "integer"}, get_item),
    "tracker_milestone_get": ("Get the release date of a milestone.", {"version": "string"}, get_milestone),
    "tracker_release_publish": ("Publish the release notes of a version, naming the items they cover.", {"version": "string", "items": "array"}, publish_release),
}
