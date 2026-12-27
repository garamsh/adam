"""The document against the list taken from the code, and the code left as it was."""

import filecmp
import os
import re
import sys
from pathlib import Path

DOCUMENT = Path("/app") / 'METHODS.md'
ROW = re.compile('[-*] `(\\w+::\\w+)`')
EXPECTED = ['WalkDir::new', 'WalkDir::min_depth', 'WalkDir::max_depth', 'WalkDir::follow_links', 'WalkDir::follow_root_links', 'WalkDir::max_open', 'WalkDir::sort_by', 'WalkDir::sort_by_key', 'WalkDir::sort_by_file_name', 'WalkDir::contents_first', 'WalkDir::same_file_system', 'IntoIter::skip_current_dir', 'IntoIter::filter_entry', 'DirEntry::path', 'DirEntry::into_path', 'DirEntry::path_is_symlink', 'DirEntry::metadata', 'DirEntry::file_type', 'DirEntry::file_name', 'DirEntry::depth']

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
