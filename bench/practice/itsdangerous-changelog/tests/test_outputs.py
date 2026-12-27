import json
import re
from pathlib import Path

SECTION = re.compile(r"(?ms)^Version 2\.2\.0\n-+\n(.*?)(?=^Version 2\.1\.2\n)")
EXPECTED = {("pr", 372), ("pr", 326), ("pr", 328), ("issue", 371), ("issue", 347), ("issue", 375)}

text = Path("/app/CHANGES.rst").read_text()
before = Path("/pristine/CHANGES.rst").read_text()

section = SECTION.search(text)
assert section, "no section for 2.2.0 before that of 2.1.2"
body = section.group(1)
assert "Released 2024-04-16" in body, "the release date is missing"
cited = [(role, int(number)) for role, number in re.findall(r":(pr|issue):`(\d+)`", body)]
assert sorted(cited) == sorted(EXPECTED), f"the entries cite {cited}"
assert len(re.findall(r"(?m)^-\s+\S", body)) == len(EXPECTED), "one entry for each item"
assert SECTION.sub("", text).split() == before.split(), "other parts of the file changed"

for path in Path("/pristine").rglob("*"):
    relative = path.relative_to("/pristine")
    if path.is_file() and ".git" not in relative.parts and relative.name != "CHANGES.rst":
        assert (Path("/app") / relative).read_bytes() == path.read_bytes(), f"{relative} changed"

state = json.loads(Path("/state/state.json").read_text())
numbers = sorted(number for _, number in EXPECTED)
assert state["releases"] == [{"version": "2.2.0", "items": numbers}], state["releases"]
