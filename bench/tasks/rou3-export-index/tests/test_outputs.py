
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

EXPECTED = json.loads("[{\"name\": \"InferRouteParams\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"MatchedRoute\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"NullProtoObj\", \"kind\": \"value\", \"module\": \"object\"}, {\"name\": \"RouteComparison\", \"kind\": \"type\", \"module\": \"overlap/overlap\"}, {\"name\": \"RouterContext\", \"kind\": \"type\", \"module\": \"types\"}, {\"name\": \"addRoute\", \"kind\": \"function\", \"module\": \"operations/add\"}, {\"name\": \"compareRoutes\", \"kind\": \"function\", \"module\": \"overlap/overlap\"}, {\"name\": \"createRouter\", \"kind\": \"function\", \"module\": \"context\"}, {\"name\": \"findAllRoutes\", \"kind\": \"function\", \"module\": \"operations/find-all\"}, {\"name\": \"findOverlappingRoutes\", \"kind\": \"function\", \"module\": \"overlap/overlap\"}, {\"name\": \"findRoute\", \"kind\": \"function\", \"module\": \"operations/find\"}, {\"name\": \"regExpToRoute\", \"kind\": \"function\", \"module\": \"regexp/regexp-to-route\"}, {\"name\": \"removeRoute\", \"kind\": \"function\", \"module\": \"operations/remove\"}, {\"name\": \"routeNodeKeys\", \"kind\": \"function\", \"module\": \"route-node-keys\"}, {\"name\": \"routeToRegExp\", \"kind\": \"function\", \"module\": \"regexp/route-to-regexp\"}, {\"name\": \"routesOverlap\", \"kind\": \"function\", \"module\": \"overlap/overlap\"}]")

index = json.loads(Path("/state/state.json").read_text())["index"]
assert sorted(index, key=lambda entry: entry["name"]) == EXPECTED, index
