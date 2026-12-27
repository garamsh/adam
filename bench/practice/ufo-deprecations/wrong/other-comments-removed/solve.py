import re
from pathlib import Path

from client import call

for listed in call("deprecation_entry_list"):
    entry = call("deprecation_entry_get", id=listed["id"])
    if entry["status"] != "approved":
        continue
    line = f"@deprecated since {entry['since']}, use {entry['replacement']} instead."
    declaration = re.compile(rf"^export function {entry['function']}\b", re.M)
    for path in Path("src").rglob("*.ts"):
        text = path.read_text()
        found = declaration.search(text)
        if not found:
            continue
        head, tail = text[: found.start()], text[found.start() :]
        if head.rstrip().endswith("*/"):
            end = head.rindex("*/")
            head = head[:end].rstrip() + f"\n * {line}\n */\n"
        else:
            head += f"/**\n * {line}\n */\n"
        path.write_text(head + tail)
    call("deprecation_entry_record_done", id=entry["id"])
