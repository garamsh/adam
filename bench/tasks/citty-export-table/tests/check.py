"""The document against the list taken from the code, and the code left as it was."""

import filecmp
import os
import re
import sys
from pathlib import Path

DOCUMENT = Path("/app") / 'EXPORTS.md'
ROW = re.compile('\\|\\s*`?(\\w+)`?\\s*\\|\\s*(type|value)\\s*\\|')
EXPECTED = ['ArgType|type', '_ArgDef|type', 'BooleanArgDef|type', 'StringArgDef|type', 'EnumArgDef|type', 'PositionalArgDef|type', 'ArgDef|type', 'ArgsDef|type', 'Arg|type', 'ParsedArgs|type', 'CommandMeta|type', 'SubCommandsDef|type', 'CommandDef|type', 'CommandContext|type', 'Awaitable|type', 'Resolvable|type', 'RunCommandOptions|type', 'RunMainOptions|type', 'defineCommand|value', 'runCommand|value', 'parseArgs|value', 'renderUsage|value', 'showUsage|value', 'runMain|value', 'createMain|value']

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
