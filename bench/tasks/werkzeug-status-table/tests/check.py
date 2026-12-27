"""The document against the list taken from the code, and the code left as it was."""

import filecmp
import os
import re
import sys
from pathlib import Path

DOCUMENT = Path("/app") / 'STATUS.md'
ROW = re.compile('\\|\\s*(\\d{3})\\s*\\|\\s*`?([A-Za-z_]+)`?\\s*\\|')
EXPECTED = ['400|BadRequest', '400|BadRequestKeyError', '400|ClientDisconnected', '400|SecurityError', '400|BadHost', '401|Unauthorized', '403|Forbidden', '404|NotFound', '405|MethodNotAllowed', '406|NotAcceptable', '408|RequestTimeout', '409|Conflict', '410|Gone', '411|LengthRequired', '412|PreconditionFailed', '413|RequestEntityTooLarge', '414|RequestURITooLarge', '415|UnsupportedMediaType', '416|RequestedRangeNotSatisfiable', '417|ExpectationFailed', '418|ImATeapot', '422|UnprocessableEntity', '423|Locked', '424|FailedDependency', '428|PreconditionRequired', '429|TooManyRequests', '431|RequestHeaderFieldsTooLarge', '451|UnavailableForLegalReasons', '500|InternalServerError', '501|NotImplemented', '502|BadGateway', '503|ServiceUnavailable', '504|GatewayTimeout', '505|HTTPVersionNotSupported']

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
