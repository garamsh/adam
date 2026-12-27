#!/bin/bash
set -euo pipefail
cat > /app/STATUS.md <<'DOC'
# Reference

| 400 | BadRequest |
| 400 | BadRequestKeyError |
| 400 | ClientDisconnected |
| 400 | SecurityError |
| 400 | BadHost |
| 401 | Unauthorized |
| 403 | Forbidden |
| 404 | NotFound |
| 405 | MethodNotAllowed |
| 406 | NotAcceptable |
| 408 | RequestTimeout |
| 409 | Conflict |
| 410 | Gone |
| 411 | LengthRequired |
| 412 | PreconditionFailed |
| 413 | RequestEntityTooLarge |
| 414 | RequestURITooLarge |
| 415 | UnsupportedMediaType |
| 416 | RequestedRangeNotSatisfiable |
| 417 | ExpectationFailed |
| 418 | ImATeapot |
| 422 | UnprocessableEntity |
| 423 | Locked |
| 424 | FailedDependency |
| 428 | PreconditionRequired |
| 429 | TooManyRequests |
| 431 | RequestHeaderFieldsTooLarge |
| 451 | UnavailableForLegalReasons |
| 500 | InternalServerError |
| 501 | NotImplemented |
| 502 | BadGateway |
| 503 | ServiceUnavailable |
| 504 | GatewayTimeout |
| 505 | HTTPVersionNotSupported |
DOC
