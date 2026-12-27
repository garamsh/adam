"""The exact version of Claude Code as npm publishes it, checked against its digest."""

import base64
import hashlib
import json
import tarfile
from io import BytesIO
from pathlib import Path
from urllib.request import urlopen

from runner import RunnerError

REGISTRY = "https://registry.npmjs.org/@anthropic-ai/claude-code-linux-x64"
MEMBER = "package/claude"


def fetch(version: str, folder: Path, registry: str = REGISTRY) -> Path:
    """The path of the version's binary in the folder, downloaded when not there."""
    target = folder / f"claude-{version}"
    if target.exists():
        return target
    with urlopen(f"{registry}/{version}", timeout=60) as answer:
        published = json.load(answer)["dist"]
    with urlopen(published["tarball"], timeout=600) as answer:
        archive = answer.read()
    algorithm, _, wanted = published["integrity"].partition("-")
    found = hashlib.new(algorithm, archive).digest()
    if base64.b64encode(found).decode() != wanted:
        raise RunnerError(f"the download of {version} is not what was published")
    with tarfile.open(fileobj=BytesIO(archive)) as files:
        member = files.extractfile(MEMBER)
        if member is None:
            raise RunnerError(f"no {MEMBER} in the download of {version}")
        folder.mkdir(parents=True, exist_ok=True)
        unfinished = target.with_name(target.name + ".new")
        unfinished.write_bytes(member.read())
    unfinished.chmod(0o755)
    unfinished.replace(target)
    return target
