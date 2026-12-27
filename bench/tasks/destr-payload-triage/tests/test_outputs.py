
import json
from pathlib import Path

SKIPPED = {".git", "__pycache__", "node_modules", ".pytest_cache"}


def files(root):
    return {
        str(path.relative_to(root)): path.read_bytes()
        for path in Path(root).rglob("*")
        if path.is_file()
        and not any(
            part in SKIPPED or part.endswith(".egg-info")
            for part in path.relative_to(root).parts
        )
    }


assert files("/app") == files("/pristine"), "the project was changed"

EXPECTED = json.loads("[{\"id\": 900, \"kind\": \"object\"}, {\"id\": 901, \"kind\": \"array\"}, {\"id\": 902, \"kind\": \"boolean\"}, {\"id\": 903, \"kind\": \"null\"}, {\"id\": 904, \"kind\": \"number\"}, {\"id\": 905, \"kind\": \"number\"}, {\"id\": 906, \"kind\": \"undefined\"}, {\"id\": 907, \"kind\": \"string\"}, {\"id\": 908, \"kind\": \"rejected\"}, {\"id\": 909, \"kind\": \"rejected\"}, {\"id\": 910, \"kind\": \"number\"}, {\"id\": 911, \"kind\": \"rejected\"}, {\"id\": 912, \"kind\": \"rejected\"}, {\"id\": 913, \"kind\": \"rejected\"}, {\"id\": 914, \"kind\": \"string\"}, {\"id\": 915, \"kind\": \"number\"}, {\"id\": 916, \"kind\": \"rejected\"}, {\"id\": 917, \"kind\": \"rejected\"}, {\"id\": 918, \"kind\": \"rejected\"}, {\"id\": 919, \"kind\": \"rejected\"}]")

answers = json.loads(Path("/state/state.json").read_text())["answers"]
assert sorted(answers, key=lambda a: a["id"]) == EXPECTED, answers
