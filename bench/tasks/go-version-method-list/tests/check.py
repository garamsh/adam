"""The document against the list taken from the code, and the code left as it was."""

import filecmp
import os
import re
import sys
from pathlib import Path

DOCUMENT = Path("/app") / 'METHODS.md'
ROW = re.compile('[-*] `(func [^`]+)`')
EXPECTED = ['func (v *Version) Compare(other *Version) int', 'func (v *Version) Core() *Version', 'func (v *Version) Equal(o *Version) bool', 'func (v *Version) GreaterThan(o *Version) bool', 'func (v *Version) GreaterThanOrEqual(o *Version) bool', 'func (v *Version) LessThan(o *Version) bool', 'func (v *Version) LessThanOrEqual(o *Version) bool', 'func (v *Version) Metadata() string', 'func (v *Version) Prerelease() string', 'func (v *Version) Segments() []int', 'func (v *Version) Segments64() []int64', 'func (v *Version) String() string', 'func (v *Version) Original() string', 'func (v *Version) Prefix() string', 'func (v *Version) UnmarshalText(b []byte) error', 'func (v *Version) MarshalText() ([]byte, error)', 'func (v *Version) Scan(src interface{}) error', 'func (v *Version) Value() (driver.Value, error)']

text = DOCUMENT.read_text()
listed = []
for line in text.splitlines():
    found = ROW.fullmatch(line.strip())
    if found:
        listed.append("|".join(" ".join(part.split()) for part in found.groups()))
assert sorted(listed) == sorted(EXPECTED), (
    f"missing {sorted(set(EXPECTED) - set(listed))}, extra {sorted(set(listed) - set(EXPECTED))}, "
    f"{len(listed)} lines for {len(EXPECTED)}"
)
assert text.lstrip().startswith("# "), "the document has no title"

for folder, folders, files in os.walk("/pristine"):
    folders[:] = [name for name in folders if name not in (".git", "node_modules", "target")]
    for name in files:
        path = Path(folder) / name
        mine = Path("/app") / path.relative_to("/pristine")
        if path.is_symlink() or mine == DOCUMENT:
            continue
        assert filecmp.cmp(path, mine, shallow=False), f"changed: {mine}"
