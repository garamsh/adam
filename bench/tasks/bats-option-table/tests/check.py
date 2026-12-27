"""The document against the list taken from the code, and the code left as it was."""

import filecmp
import os
import re
import sys
from pathlib import Path

DOCUMENT = Path("/app") / 'OPTIONS.md'
ROW = re.compile('\\|\\s*`?(-[\\w-]+(?:, --[\\w-]+)*)`?\\s*\\|\\s*(yes|no)\\s*\\|')
EXPECTED = ['-h, --help|no', '-v, --version|no', '-c, --count|no', '--allow-empty-suite|no', '-f, --filter|yes', '--negative-filter|yes', '-F, --formatter|yes', '--report-formatter|yes', '-o, --output|yes', '-p, --pretty|no', '-j, --jobs|yes', '--parallel-binary-name|yes', '-r, --recursive|no', '-t, --tap|no', '-T, --timing|no', '--abort|no', '--no-parallelize-across-files|no', '--no-parallelize-within-files|no', '--no-tempdir-cleanup|no', '--errexit|no', '-x, --trace|no', '--print-output-on-failure|no', '--show-output-of-passing-tests|no', '--verbose-run|no', '--gather-test-outputs-in|yes', '--setup-suite-file|yes', '--code-quote-style|yes', '--filter-status|yes', '--filter-tags|yes', '--line-reference-format|yes']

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
