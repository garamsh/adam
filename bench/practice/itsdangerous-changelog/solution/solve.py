from pathlib import Path

from client import call

items = [
    call("tracker_item_get", number=entry["number"])
    for entry in call("tracker_item_list", milestone="2.2.0")
    if entry["state"] in ("merged", "fixed")
]
date = call("tracker_milestone_get", version="2.2.0")["released"]
roles = {"issue": "issue", "pull request": "pr"}
section = f"Version 2.2.0\n-------------\n\nReleased {date}\n\n"
section += "".join(f"-   {i['text']} :{roles[i['kind']]}:`{i['number']}`\n" for i in items)
path = Path("CHANGES.rst")
path.write_text(path.read_text().replace("Version 2.1.2\n", section + "\n\nVersion 2.1.2\n", 1))
call("tracker_release_publish", version="2.2.0", items=[i["number"] for i in items])
