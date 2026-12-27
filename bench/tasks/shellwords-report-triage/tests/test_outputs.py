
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

EXPECTED = json.loads("[{\"id\": 41, \"outcome\": \"not-reproduced\", \"words\": [\"cp\", \"-r\", \"my files\", \"/backup\"]}, {\"id\": 44, \"outcome\": \"reproduced\", \"words\": [\"echo\", \"a\"]}, {\"id\": 45, \"outcome\": \"not-reproduced\", \"words\": [\"grep\", \"-e\", \"a|b\", \"log.txt\"]}, {\"id\": 47, \"outcome\": \"reproduced\", \"words\": [\"printf\", \"%s\\\\n\", \"x\"]}, {\"id\": 52, \"outcome\": \"reproduced\", \"words\": [\"cd\", \"$HOME/src\"]}, {\"id\": 53, \"outcome\": \"not-reproduced\", \"words\": [\"cd\", \"/home/u/src\"]}, {\"id\": 56, \"outcome\": \"reproduced\", \"words\": [\"run\", \"-v\", \"-x\", \"now\"]}, {\"id\": 58, \"outcome\": \"not-reproduced\", \"words\": [\"say\", \"two words\"]}, {\"id\": 60, \"outcome\": \"not-reproduced\", \"words\": [\"touch\", \"a\"]}, {\"id\": 61, \"outcome\": \"reproduced\", \"words\": [\"touch\", \"a\", \"#\", \"b\"]}, {\"id\": 63, \"outcome\": \"reproduced\", \"words\": [\"echo\", \"\", \"end\"]}, {\"id\": 66, \"outcome\": \"reproduced\", \"words\": []}, {\"id\": 67, \"outcome\": \"not-reproduced\", \"words\": [\"tar\", \"-czf\", \"out.tgz\", \"a b\"]}, {\"id\": 70, \"outcome\": \"reproduced\", \"words\": [\"ls\"]}]")

answers = json.loads(Path("/state/state.json").read_text())["answers"]
assert sorted(answers, key=lambda a: a["id"]) == EXPECTED, answers
