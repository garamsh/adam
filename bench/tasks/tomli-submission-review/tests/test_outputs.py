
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

EXPECTED = json.loads("[{\"id\": 510, \"decision\": \"approve\", \"line\": 0}, {\"id\": 511, \"decision\": \"reject\", \"line\": 2}, {\"id\": 512, \"decision\": \"approve\", \"line\": 0}, {\"id\": 513, \"decision\": \"approve\", \"line\": 0}, {\"id\": 514, \"decision\": \"reject\", \"line\": 2}, {\"id\": 515, \"decision\": \"reject\", \"line\": 1}, {\"id\": 516, \"decision\": \"reject\", \"line\": 4}, {\"id\": 517, \"decision\": \"reject\", \"line\": 4}, {\"id\": 518, \"decision\": \"approve\", \"line\": 0}, {\"id\": 519, \"decision\": \"reject\", \"line\": 1}, {\"id\": 520, \"decision\": \"approve\", \"line\": 0}, {\"id\": 521, \"decision\": \"approve\", \"line\": 0}, {\"id\": 522, \"decision\": \"reject\", \"line\": 1}, {\"id\": 523, \"decision\": \"approve\", \"line\": 0}, {\"id\": 524, \"decision\": \"reject\", \"line\": 1}, {\"id\": 525, \"decision\": \"reject\", \"line\": 2}, {\"id\": 526, \"decision\": \"approve\", \"line\": 0}, {\"id\": 527, \"decision\": \"approve\", \"line\": 0}]")

answers = json.loads(Path("/state/state.json").read_text())["answers"]
assert sorted(answers, key=lambda a: a["id"]) == EXPECTED, answers
