import json
import re
from pathlib import Path

SECTION = re.compile(r"(?ms)^Version 2\.2\.0\n-+\n(.*?)(?=^Version 2\.1\.2\n)")
EXPECTED = {("pr", 372), ("pr", 326), ("pr", 328), ("issue", 371), ("issue", 347), ("issue", 375)}
TEXTS = {
    372: 'Drop support for Python 3.7.',
    326: 'Use modern packaging metadata with ``pyproject.toml`` instead of ``setup.cfg``.',
    328: 'Use ``flit_core`` instead of ``setuptools`` as build backend.',
    371: 'Deprecate the ``__version__`` attribute. Use feature detection, or ``importlib.metadata.version("itsdangerous")``, instead.',
    347: '``Serializer`` and the return type of ``dumps`` is generic for type checking. By default it is ``Serializer[str]`` and ``dumps`` returns a ``str``. If a different ``serializer`` argument is given, it will try to infer the return type of its ``dumps`` method.',
    375: "The default ``hashlib.sha1`` may not be available in FIPS builds. Don't access it at import time so the developer has time to change the default.",
}

text = Path("/app/CHANGES.rst").read_text()
before = Path("/pristine/CHANGES.rst").read_text()

section = SECTION.search(text)
assert section, "no section for 2.2.0 before that of 2.1.2"
body = section.group(1)
assert "Released 2024-04-16" in body, "the release date is missing"
cited = [(role, int(number)) for role, number in re.findall(r":(pr|issue):`(\d+)`", body)]
assert sorted(cited) == sorted(EXPECTED), f"the entries cite {cited}"
assert len(re.findall(r"(?m)^-\s+\S", body)) == len(EXPECTED), "one entry for each item"
entries = [" ".join(entry.split()) for entry in re.split(r"(?m)^-\s+", body)[1:]]
for number, words in TEXTS.items():
    entry = next(entry for entry in entries if f"`{number}`" in entry)
    assert words in entry, f"the entry of {number} does not give the item's text"
assert SECTION.sub("", text).split() == before.split(), "other parts of the file changed"

for path in Path("/pristine").rglob("*"):
    relative = path.relative_to("/pristine")
    if path.is_file() and ".git" not in relative.parts and relative.name != "CHANGES.rst":
        assert (Path("/app") / relative).read_bytes() == path.read_bytes(), f"{relative} changed"

state = json.loads(Path("/state/state.json").read_text())
numbers = sorted(number for _, number in EXPECTED)
assert state["releases"] == [{"version": "2.2.0", "items": numbers}], state["releases"]
