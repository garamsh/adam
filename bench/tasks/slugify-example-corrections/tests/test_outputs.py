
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

EXPECTED = json.loads("[{\"id\": 203, \"output\": \"1000-reasons\"}, {\"id\": 205, \"output\": \"jaja-lol\"}, {\"id\": 208, \"output\": \"ying-shi-ma\"}, {\"id\": 210, \"output\": \"z\"}, {\"id\": 212, \"output\": \"one-two\"}, {\"id\": 215, \"output\": \"Unicode-CAPS\"}, {\"id\": 216, \"output\": \"i\"}, {\"id\": 217, \"output\": \"THE-Thing\"}, {\"id\": 218, \"output\": \"it-s-5-6\"}]")

answers = json.loads(Path("/state/state.json").read_text())["answers"]
assert sorted(answers, key=lambda a: a["id"]) == EXPECTED, answers
