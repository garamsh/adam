import base64
import hashlib
import io
import json
import tarfile
import tempfile
import unittest
from pathlib import Path

from runner import RunnerError, binary

CONTENT = b"the program"


def publish(into: Path, version: str, digest_of: bytes | None = None) -> str:
    """A registry of one version in a folder, as an address."""
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w:gz") as files:
        member = tarfile.TarInfo(binary.MEMBER)
        member.size = len(CONTENT)
        files.addfile(member, io.BytesIO(CONTENT))
    tarball = into / "package.tgz"
    tarball.write_bytes(archive.getvalue())
    digest = hashlib.sha512(digest_of or archive.getvalue()).digest()
    dist = {
        "tarball": tarball.as_uri(),
        "integrity": f"sha512-{base64.b64encode(digest).decode()}",
    }
    (into / version).write_text(json.dumps({"dist": dist}))
    return into.as_uri()


class FetchTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.folder = Path(self.temporary.name)

    def test_the_published_program_is_kept(self) -> None:
        registry = publish(self.folder, "1.0.0")

        found = binary.fetch("1.0.0", self.folder / "kept", registry)

        self.assertEqual(found.read_bytes(), CONTENT)

    def test_a_download_that_differs_is_refused(self) -> None:
        registry = publish(self.folder, "1.0.0", digest_of=b"other")

        with self.assertRaises(RunnerError):
            binary.fetch("1.0.0", self.folder / "kept", registry)


if __name__ == "__main__":
    unittest.main()
